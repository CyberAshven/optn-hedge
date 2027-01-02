// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Requests over real connections: what a page, a bot or another server sees.

use super::*;
use crate::config::Config;
use crate::copies::tests::{relays, world_with_copies};
use crate::http::Http;
use crate::nodes::tests::{world_with, Manners};
use crate::nostr::tests::Manners::Honest;
use crate::records::{OptionRecord, OptionStatus};
use crate::store::{Changes, Store};
use crate::testing::{
    self, dollars, funding_of, option_coins, option_collateral, payment, payment_of, spending,
    TempDir, Trader, World, COIN, SERIES, WEEK,
};
use optn_core::address::Network;
use optn_core::draft::{Holding, WalletCoin};
use optn_core::option::{build_exercise, build_offers, OptionKind, SETTLE_SECONDS};
use optn_core::spot::{build_cancel, SpotSide};
use optn_core::tokens::{build_claim, faucet_locking_bytecode, TEST_DOLLARS_PER_CLAIM};
use optn_core::tx::{Transaction, TxOutput};
use optn_match::cancel_signing_digest;
use optn_mm::http::Endpoint;
use optn_mm::solver::Market;
use optn_mm::writer::Shelf;
use optn_mm::{Bot, Config as BotConfig};
use std::collections::HashMap;
use std::sync::Mutex;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

async fn serve(app: &Arc<App>) -> SocketAddr {
    testing::serve(router(app.clone())).await
}

/// Serves the API behind a proxy that loses the answers to the requests in
/// `lost`, like "GET /api/v1/oracles", once the server has done its part.
async fn serve_behind_proxy(app: &Arc<App>, lost: Arc<Mutex<String>>) -> Endpoint {
    let proxy = from_fn(move |request: Request, next: Next| {
        let asked = format!("{} {}", request.method(), request.uri().path());
        let is_lost = *lost.lock().unwrap() == asked;
        async move {
            let answer = next.run(request).await;
            match is_lost {
                true => (StatusCode::BAD_GATEWAY, "<h1>Bad gateway</h1>").into_response(),
                false => answer,
            }
        }
    });
    let address = testing::serve(router(app.clone()).layer(proxy)).await;
    Endpoint::parse(&format!("http://{address}")).unwrap()
}

struct Answer {
    status: u16,
    headers: HashMap<String, String>,
    body: String,
}

impl Answer {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap()
    }

    fn error(&self) -> String {
        self.json()["error"].as_str().unwrap().to_string()
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }
}

struct Api(SocketAddr);

impl Api {
    async fn send(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Answer {
        let mut stream = TcpStream::connect(self.0).await.unwrap();
        let length = body.len();
        let mut request = format!(
            "{method} {path} HTTP/1.1\r\nhost: x\r\nconnection: close\r\ncontent-length: {length}\r\n"
        );
        for (name, value) in headers {
            request += &format!("{name}: {value}\r\n");
        }
        request += "\r\n";
        request += body;
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.unwrap();
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        let mut lines = head.lines();
        let status = lines.next().unwrap().split(' ').nth(1).unwrap();
        let header = |line: &str| {
            let (name, value) = line.split_once(": ").unwrap();
            (name.to_string(), value.to_string())
        };
        Answer {
            status: status.parse().unwrap(),
            headers: lines.map(header).collect(),
            body: body.to_string(),
        }
    }

    async fn get(&self, path: &str) -> Answer {
        self.send("GET", path, &[], "").await
    }

    async fn post(&self, path: &str, body: Value) -> Answer {
        self.send("POST", path, &[], &body.to_string()).await
    }
}

/// A server with a chain, an oracle and traders, and its API.
async fn world(settings: &[(&str, &str)]) -> (World, Api) {
    let world = World::new(settings);
    let api = Api(serve(&world.app).await);
    (world, api)
}

/// A P2P offer of the short side, as its page sends it.
fn offer_body(world: &World) -> Value {
    json!({
        "oraclePublicKey": world.oracle.public_key_hex(),
        "makerSide": "short",
        "mode": "hedge",
        "makerAddress": world.short.address(),
        "makerMutualRedeemPublicKey": world.short.public_key(),
        "collateralBch": 1,
        "lowLiquidationPriceMultiplier": 0.75,
        "highLiquidationPriceMultiplier": 10,
        "durationInSeconds": WEEK,
    })
}

#[tokio::test]
async fn any_page_may_read_every_answer() {
    let (_, api) = world(&[]).await;
    let from_elsewhere = [("origin", "https://elsewhere.example")];
    for path in ["/api/v1/health", "/api/v1/contracts/none", "/api/nothing"] {
        let answer = api.send("GET", path, &from_elsewhere, "").await;
        assert_eq!(answer.header("access-control-allow-origin"), Some("*"));
        assert_eq!(answer.header("x-content-type-options"), Some("nosniff"));
        assert_eq!(answer.header("x-frame-options"), Some("DENY"));
        assert_eq!(answer.header("referrer-policy"), Some("no-referrer"));
        assert_eq!(answer.header("content-type"), Some("application/json"));
    }
    // What a browser asks before it sends a request of another page.
    let question = [
        from_elsewhere[0],
        ("access-control-request-method", "DELETE"),
        ("access-control-request-headers", "x-cancel-token"),
    ];
    let answer = api.send("OPTIONS", "/api/v1/offers/x", &question, "").await;
    assert_eq!(answer.status, 200);
    assert_eq!(answer.header("access-control-allow-methods"), Some("*"));
    assert_eq!(answer.header("access-control-allow-headers"), Some("*"));
}

#[tokio::test]
async fn a_request_that_fails_says_why() {
    let (world, api) = world(&[]).await;
    let missing = api.get("/api/v2/health").await;
    assert_eq!(
        (missing.status, missing.error()),
        (404, "There is no such API route.".into())
    );
    for path in [
        "/api/v1/contracts/x",
        "/api/v1/orders/x",
        "/api/v1/onchain-offers/x",
        "/api/v1/options/x",
    ] {
        let missing = api.get(path).await;
        assert_eq!(missing.status, 404, "{path}");
        assert!(missing.error().contains("not found"), "{path}");
    }
    assert_eq!(api.get("/api/v1/simulate").await.status, 405);

    let broken = api.send("POST", "/api/v1/offers", &[], "{").await;
    assert_eq!(broken.status, 400);
    assert!(broken.error().contains("not understood"));
    let empty = api.send("POST", "/api/v1/offers", &[], "").await;
    assert!(empty.error().contains("missing field"), "{}", empty.body);
    let mut offer = offer_body(&world);
    offer["makerSide"] = json!("both");
    let unknown = api.post("/api/v1/offers", offer).await;
    assert!(
        unknown.error().contains("unknown variant"),
        "{}",
        unknown.body
    );
    let limit = api.get("/api/v1/orders?limit=many").await;
    assert_eq!(limit.status, 400);
    assert!(limit.error().contains("invalid digit"), "{}", limit.body);

    let largest = format!("\"{}\"", "a".repeat(MAX_BODY_BYTES - 2));
    let read = api.send("POST", "/api/v1/offers", &[], &largest).await;
    assert_eq!(read.status, 400);
    let too_large = api
        .send("POST", "/api/v1/offers", &[], &(largest + " "))
        .await;
    assert_eq!(too_large.status, 413);
    assert!(!too_large.error().is_empty());
}

#[tokio::test]
async fn every_address_has_its_own_budget() {
    let (world, api) = world(&[
        ("RATE_LIMIT_WRITE_PER_MIN", "2"),
        ("RATE_LIMIT_EXEMPT_IPS", "203.0.113.9"),
    ])
    .await;
    let write = async |client: &str| {
        // This machine is a trusted proxy, so the address it reports counts.
        let headers = [("x-forwarded-for", client)];
        api.send("POST", "/api/v1/offers", &headers, "{}").await
    };
    assert_eq!(write("203.0.113.1").await.status, 400);
    assert_eq!(write("203.0.113.1").await.status, 400);
    let refused = write("203.0.113.1").await;
    assert_eq!(refused.status, 429);
    assert_eq!(refused.header("retry-after"), Some("30"));
    let error = "Too many requests. Try again in 30 seconds.";
    let expected = json!({"error": error, "retryAfterSeconds": 30});
    assert_eq!(refused.json(), expected);
    assert_eq!(refused.header("access-control-allow-origin"), Some("*"));
    assert_eq!(write("203.0.113.2").await.status, 400);
    for _ in 0..5 {
        assert_eq!(write("203.0.113.9").await.status, 400);
    }
    let headers = [("x-forwarded-for", "203.0.113.1")];
    let read = api.send("GET", "/api/v1/offers", &headers, "").await;
    assert_eq!(read.status, 200);
    world.advance(30_000);
    assert_eq!(write("203.0.113.1").await.status, 400);
    assert_eq!(write("203.0.113.1").await.status, 429);
}

#[tokio::test]
async fn without_the_chain_the_routes_that_need_it_say_so() {
    let offers_on = |name: &str| (name == "ONCHAIN_OFFERS").then(|| "on".to_string());
    let config = Config::from_settings(offers_on).unwrap();
    let store = Store::in_memory().unwrap();
    let http = Http::Fake(Arc::new(|_, _| bail!("no answer")));
    let app = App::with(config, store, None, http, Arc::new(crate::app::now_ms)).unwrap();
    let api = Api(serve(&Arc::new(app)).await);
    for path in [
        "/market",
        "/series",
        "/orders",
        "/batches",
        "/onchain-offers",
        "/onchain-offers/x",
        "/options",
        "/options/x",
        "/spot",
        "/spot/x",
        "/chain/tip",
    ] {
        let answer = api.get(&format!("/api/v1{path}")).await;
        assert_eq!(answer.status, 503, "{path}");
        assert!(answer.error().contains("ELECTRUM_SERVERS=none"));
    }
    let health = api.get("/api/v1/health").await.json();
    assert_eq!(health["chainVerification"], false);
    assert_eq!(health["chainServers"], Value::Null);
    assert_eq!(health["onchainOffers"], false);
    assert_eq!(health["options"], false);
    assert_eq!(health["spot"], false);
    assert_eq!(
        api.get("/api/v1/offers").await.json(),
        json!({"offers": []})
    );
}

/// Whoever offers options has to know when the chain may have them all the same.
#[tokio::test]
async fn an_error_about_new_options_says_when_nothing_is_certain() {
    let (world, api) = world(&[]).await;
    let terms = world.option_terms(OptionKind::Put);
    let signed = world.sign_options(&terms, &option_collateral(OptionKind::Put), 1);
    let post = async || {
        let body = json!({"transactionHex": signed});
        api.post("/api/v1/options", body).await.status
    };
    world.chain.ledger().refusal = Some("bad-txns".into());
    assert_eq!(post().await, 400);
    world.chain.ledger().refusal = None;
    world.chain.ledger().loses_answers = true;
    world.chain.ledger().leaves_after_sending = true;
    assert_eq!((post().await, post().await), (502, 502));
    world.chain.ledger().offline = false;
    assert_eq!(post().await, 201);
    assert_eq!(world.chain.ledger().sent.len(), 1);
}

/// An order from its start to its end, with the requests a page makes.
#[tokio::test]
async fn a_spot_order_is_placed_filled_and_taken_back() {
    const BCH: i64 = 100_000_000;
    let (world, api) = world(&[]).await;
    assert_eq!(api.get("/api/v1/health").await.json()["spot"], true);
    let mut page = Socket::open(&api).await;
    page.event().await;
    let (spot, terms) = ("/api/v1/spot", world.spot_terms(SpotSide::Sell));
    let empty = api.get(spot).await.json();
    assert_eq!(
        (&empty["orders"], &empty["trades"]),
        (&json!([]), &json!([]))
    );
    assert_eq!(empty["dollars"], json!(["TEST-USD"]));
    assert_eq!(empty["fee"], json!(terms.fee));
    assert_eq!(empty["leastSatoshis"], "1000000");

    let signed = world.sign_spot(&terms, BCH, &[]);
    let posted = api.post(spot, json!({"transactionHex": signed})).await;
    assert_eq!(posted.status, 201, "{}", posted.body);
    let order = posted.json()["order"].clone();
    let id = order["id"].as_str().unwrap();
    assert_eq!(order["terms"], json!(terms));
    let state = (&order["status"], &order["openSatoshis"], &order["trades"]);
    assert_eq!(state, (&json!("open"), &json!("100000000"), &json!([])));
    assert_eq!(api.get(spot).await.json()["orders"], json!([order]));
    assert_eq!(
        api.get(&format!("{spot}/{id}")).await.json()["order"],
        order
    );
    assert_eq!(api.get(&format!("{spot}/x")).await.status, 404);
    let event = page.event().await;
    assert_eq!(event, json!({"type": "spot_updated", "order": order}));
    let market = api.get("/api/v1/market").await.json();
    let buy = json!({"price": 400.41, "satoshis": "100000000", "orderId": id});
    assert_eq!(market["spot"][0]["buy"], buy);

    let submit = format!("{spot}/submit");
    let record = || world.app.store.spot_order(id).unwrap().order.clone();
    let signed = world.sign_spot_fill(&world.long, &[(&record(), BCH / 2)]);
    let signed = json!({"signedTransactionHex": signed});
    let filled = api.post(&submit, signed.clone()).await;
    assert_eq!(filled.status, 200, "{}", filled.body);
    let filled = filled.json()["orders"][0].clone();
    assert_eq!(filled["openSatoshis"], "50000000");
    assert_eq!(page.event().await["order"], filled);
    assert_eq!(api.post(&submit, signed).await.status, 400);
    let trade = json!({"txid": filled["coin"]["txid"], "satoshis": "50000000",
        "tokens": "20000", "atMs": world.now()});
    assert_eq!(filled["trades"], json!([trade]));
    let trades = api.get(spot).await.json()["trades"].clone();
    let mut public = trade;
    for (name, value) in [
        ("orderId", id),
        ("category", &*terms.category),
        ("deal", "buy"),
    ] {
        public[name] = json!(value);
    }
    assert_eq!(trades, json!([public]));

    let cancel = build_cancel(&[record().order()]).unwrap();
    let signed = json!({"signedTransactionHex": world.short.sign_draft(cancel)});
    let cancelled = api.post(&submit, signed).await;
    let cancelled = cancelled.json()["orders"][0].clone();
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(api.get(spot).await.json()["orders"], json!([]));
    let mine = format!("{spot}?publicKeys={}", world.short.public_key());
    assert_eq!(api.get(&mine).await.json()["orders"], json!([cancelled]));
}

/// How a contract was funded and closed early is large, and every page loads the
/// list. A wallet needs it until the contract has ended.
#[tokio::test]
async fn the_list_is_short_about_contracts_that_have_ended() {
    let (world, api) = world(&[]).await;
    let mut contract = json!(world.new_contract(WEEK).await);
    contract["fundingSession"] = json!({"status": "broadcast", "inputsDeadlineMs": 1});
    contract["mutualClose"] = json!({
        "status": "broadcast", "kind": "refund", "unsignedTransactionHex": "02",
        "shortPayoutSatoshis": "1", "longPayoutSatoshis": "2", "shortSigned": true, "longSigned": true,
        "walletConnectRequests": {"short": "{}", "long": "{}"},
        "proposedBy": "short", "proposedAtMs": 1, "expiresAtMs": 2,
    });
    let address = contract["contractAddress"].as_str().unwrap().to_string();
    for (status, has_ended) in [
        ("awaiting_funding", false),
        ("funded", false),
        ("settlement_ready", false),
        ("settled", true),
        ("voided", true),
    ] {
        contract["status"] = json!(status);
        let stored = serde_json::from_value(contract.clone()).unwrap();
        world.app.store.save_contract(stored).unwrap();
        let answer = api.get(&format!("/api/v1/contracts/{address}")).await;
        let mut expected = answer.json()["contract"].clone();
        for name in ["fundingSession", "mutualClose"] {
            assert!(expected[name].is_object(), "{status}: {name}");
            if has_ended {
                expected.as_object_mut().unwrap().remove(name);
            }
        }
        let all = api.get("/api/v1/contracts").await.json();
        assert_eq!(all["contracts"], json!([expected]), "{status}");
    }
}

/// From the offer to the payout, with the requests a page makes. No answer
/// may show where the settlement fee goes.
#[tokio::test]
async fn a_contract_from_offer_to_payout() {
    let (world, api) = world(&[]).await;
    let mut answers = String::new();
    let mut expect = |answer: Answer, status: u16| {
        assert_eq!(answer.status, status, "{}", answer.body);
        answers += &answer.body;
        answer.json()
    };
    let created = expect(api.post("/api/v1/offers", offer_body(&world)).await, 201);
    let id = created["offer"]["id"].as_str().unwrap();
    assert_eq!(created["offer"]["collateralBch"], json!(1));
    assert_eq!(created["cancelToken"].as_str().unwrap().len(), 48);
    let listed = expect(api.get("/api/v1/offers?takerSide=long").await, 200);
    assert_eq!(listed["offers"][0]["id"], id);
    assert!(listed["offers"][0].get("cancelToken").is_none());

    let taker = json!({
        "takerAddress": world.long.address(),
        "takerMutualRedeemPublicKey": world.long.public_key(),
    });
    let take = format!("/api/v1/offers/{id}/take");
    let taken = expect(api.post(&take, taker.clone()).await, 201);
    expect(api.post(&take, taker).await, 400);
    let address = taken["contract"]["contractAddress"].as_str().unwrap();
    let path = format!("/api/v1/contracts/{address}");
    let waiting = expect(api.post(&format!("{path}/funding"), json!({})).await, 409);
    assert!(waiting["error"]
        .as_str()
        .unwrap()
        .contains("not found on-chain yet"));
    expect(api.post(&format!("{path}/settle"), json!({})).await, 400);

    let txid = world.chain.add(funding_of(&world.contract(address)));
    let funding = json!({"fundingTxId": txid});
    let funded = expect(api.post(&format!("{path}/funding"), funding).await, 200);
    assert_eq!(funded["contract"]["status"], "funded");
    let preview = format!("{path}/mutual-close/preview?kind=refund");
    let preview = expect(api.get(&preview).await, 200);
    let short_input = &funded["contract"]["shortInputSatoshis"];
    assert_eq!(&preview["preview"]["shortPayoutSatoshis"], short_input);
    world.next_price(30_000);
    let check = format!("{path}/check-settlement");
    let settled = expect(api.post(&check, json!({})).await, 200);
    assert_eq!(settled["contract"]["settlementType"], "liquidation");
    assert_eq!(expect(api.get(&path).await, 200), settled);
    let all = expect(api.get("/api/v1/contracts").await, 200);
    assert_eq!(all["contracts"][0], settled["contract"]);

    let health = expect(api.get("/api/v1/health").await, 200);
    assert_eq!(
        (&health["network"], &health["contractsTracked"]),
        (&json!("chipnet"), &json!(1))
    );
    let height = world.chain.ledger().tip.height;
    let servers = json!({"listed": 1, "answering": 1, "height": height});
    assert_eq!(health["chainServers"], servers);
    assert_eq!(health["nodes"], Value::Null);
    assert_eq!(health["termsCopies"], Value::Null);
    expect(api.get("/api/v1/fee-config").await, 200);
    let recipients = &world.app.config.fees.recipients;
    assert_eq!(recipients.len(), 2);
    for recipient in recipients {
        let (_, bare) = recipient.address.split_once(':').unwrap();
        assert!(!answers.contains(bare), "a fee address was sent");
    }
}

#[tokio::test]
async fn health_counts_the_nodes_and_names_none() {
    let (world, _) = world_with(&[Manners::Honest; 2], &[]).await;
    let api = Api(serve(&world.app).await);
    let nodes = world.app.chain().unwrap().nodes.as_ref().unwrap();
    nodes.look().await;
    let health = api.get("/api/v1/health").await.json();
    let seen = json!({
        "ownListed": 0,
        "ownAnswering": 0,
        "publicAsked": 2,
        "publicAnswering": 2,
        "height": 900_000,
    });
    assert_eq!(health["nodes"], seen);
}

#[tokio::test]
async fn health_counts_the_copies_of_terms_and_names_their_author_but_no_relay() {
    let relays = relays([Honest; 3]).await;
    let world = world_with_copies(&relays);
    let api = Api(serve(&world.app).await);
    let health = async || api.get("/api/v1/health").await.json()["termsCopies"].clone();
    let before = health().await;
    world.funded_contract(WEEK).await;
    world.app.keep_copies().await;
    let author = relays[0].state().events[0].pubkey.clone();
    let seen = |answering, contracts| {
        json!({
            "relays": 3,
            "answering": answering,
            "contracts": contracts,
            "safe": contracts,
            "author": author,
        })
    };
    assert_eq!([before, health().await], [seen(0, 0), seen(3, 1)]);
}

#[tokio::test]
async fn a_payout_on_request_says_what_became_of_it() {
    let settings = [("SETTLEMENT_AUTO_BROADCAST", "false")];
    let (world, _) = world_with(&[Manners::Honest; 4], &settings).await;
    let api = Api(serve(&world.app).await);
    let contract = world.funded_contract(WEEK).await;
    let address = &contract.contract_address;
    world.next_price(30_000);
    world.app.check_contract(address).await.unwrap();
    let path = format!("/api/v1/contracts/{address}/settle");
    world.chain.ledger().refusal = Some("bad-txns".into());
    let refused = api.post(&path, json!({})).await;
    assert_eq!(refused.status, 502);
    let refused = refused.json();
    assert_eq!(refused["error"], "bad-txns");
    assert_eq!(refused["contract"]["settlementError"], "bad-txns");
    // Nodes take it.
    world.chain.ledger().refusal = None;
    world.chain.ledger().offline = true;
    let sent = api.post(&path, json!({})).await;
    assert_eq!(sent.status, 200);
    let sent = sent.json();
    assert_eq!(sent["contract"]["status"], "settlement_ready");
    let payout = world.chain.ledger().sent[0].txid();
    assert_eq!(sent["contract"]["settlementTxId"], payout);
}

#[tokio::test]
async fn the_maker_cancels_with_a_header_or_a_body() {
    let (world, api) = world(&[]).await;
    for in_header in [true, false] {
        let created = api.post("/api/v1/offers", offer_body(&world)).await.json();
        let id = created["offer"]["id"].as_str().unwrap();
        let path = format!("/api/v1/offers/{id}");
        let token = created["cancelToken"].as_str().unwrap();
        let wrong = api
            .send("DELETE", &path, &[("x-cancel-token", "no")], "")
            .await;
        assert_eq!(
            (wrong.status, wrong.error()),
            (400, "Invalid cancel token.".into())
        );
        let body = json!({"cancelToken": token}).to_string();
        let answer = if in_header {
            api.send("DELETE", &path, &[("x-cancel-token", token)], "")
                .await
        } else {
            api.send("DELETE", &path, &[], &body).await
        };
        assert_eq!(answer.json(), json!({"ok": true, "offerId": id}));
    }
}

fn order_body(world: &World, trader: &Trader, side: Side) -> Value {
    let order = world.order(trader, side, 10, 20);
    json!({
        "id": order.id,
        "seriesId": order.series_id,
        "side": order.side,
        "lots": order.lots,
        "limitPremiumBps": order.limit_premium_bps,
        "traderPubkey": order.trader_pubkey,
        "fundingOutpoints": order.funding_outpoints,
        "signature": order.signature,
    })
}

#[tokio::test]
async fn an_auction_order_from_the_book_to_a_batch() {
    let (world, api) = world(&[]).await;
    let funds = format!("/api/v1/series/{SERIES}/required-funds?side=short&lots=10");
    let funds = api.get(&funds).await.json();
    let needed: i64 = funds["satoshis"].as_str().unwrap().parse().unwrap();
    assert!((25_000_000..30_000_000).contains(&needed));
    let none = format!("/api/v1/series/{SERIES}/required-funds?lots=0");
    assert_eq!(api.get(&none).await.status, 400);
    let coins = json!({"addresses": [world.short.address()]});
    let coin = world.fund(&world.short, COIN);
    let coins = api.post("/api/v1/chain/utxos", coins).await.json();
    let listed = &coins["utxos"][0];
    assert_eq!(coin, format!("{}:0", listed["txid"].as_str().unwrap()));
    assert_eq!(listed["satoshis"], COIN.to_string());
    for addresses in [
        json!([]),
        json!(["x"]),
        json!(vec![world.short.address(); 61]),
    ] {
        let refused = json!({"addresses": addresses});
        assert_eq!(api.post("/api/v1/chain/utxos", refused).await.status, 400);
    }

    let mut ids = Vec::new();
    for trader in [&world.short, &world.short, &world.long] {
        let side = if ids.len() < 2 {
            Side::Short
        } else {
            Side::Long
        };
        let answer = api
            .post("/api/v1/orders", order_body(&world, trader, side))
            .await;
        assert_eq!(answer.status, 201, "{}", answer.body);
        ids.push(answer.json()["order"]["id"].as_str().unwrap().to_string());
    }
    let signature = world.short.sign(&cancel_signing_digest(&ids[0]));
    let path = format!("/api/v1/orders/{}", ids[0]);
    assert_eq!(api.send("DELETE", &path, &[], "").await.status, 400);
    let body = json!({"signature": signature}).to_string();
    let cancelled = api.send("DELETE", &path, &[], &body).await;
    assert_eq!(cancelled.json()["order"]["status"], "cancelled");
    let open = format!("/api/v1/orders?seriesId={SERIES}&limit=1");
    let open = api.get(&open).await.json();
    assert_eq!(open["orders"].as_array().unwrap().len(), 1);
    assert_eq!(open["orders"][0]["id"], ids[1]);
    let series = api.get("/api/v1/series").await.json();
    let mut series = series["series"].as_array().unwrap().iter();
    let series = series.find(|series| series["id"] == SERIES).unwrap();
    assert_eq!(
        series["shortLevels"],
        json!([{"premiumBps": 20, "lots": 10}])
    );
    // Whoever takes the first of them buys BCH, and whoever takes the second one sells it.
    let market = api.get("/api/v1/market").await.json();
    let mut hedges = market["hedges"].as_array().unwrap().iter();
    let hedge = hedges.find(|hedge| hedge["seriesId"] == SERIES).unwrap();
    let prices = ["buy", "sell"].map(|side| hedge[side]["price"].as_f64().unwrap());
    assert_eq!(prices, [399.21, 399.2]);

    world.next_price(40_000);
    world.app.run_due_batches().await;
    // Nobody trades with themselves, so the next round only refuses an order. One like
    // that does not get into the book any more, but an older server may have left it.
    let own = |side, limit| world.order(&world.short, side, 10, limit);
    let short = own(Side::Short, 20);
    world.app.submit_order(short).await.unwrap();
    let mut long = world.app.submit_order(own(Side::Long, 21)).await.unwrap();
    long.limit_premium_bps = 20;
    let left = Changes {
        orders: vec![long],
        ..Changes::default()
    };
    world.app.store.save(left).unwrap();
    world.next_price(40_000);
    world.app.run_due_batches().await;
    let batches = format!("/api/v1/batches?seriesId={SERIES}");
    for (wanted, lots) in [("", vec![0, 10]), ("&traded=true", vec![10])] {
        let answer = api.get(&format!("{batches}{wanted}")).await.json();
        let listed = answer["batches"].as_array().unwrap().iter();
        let matched = listed.map(|batch| batch["result"]["matchedLots"].as_i64().unwrap());
        assert_eq!(matched.collect::<Vec<_>>(), lots, "{answer}");
    }
    let filled = api.get("/api/v1/orders?status=filled").await.json();
    assert_eq!(filled["orders"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn the_server_counts_what_is_on_offer() {
    let (world, api) = world(&[]).await;
    let counts = async || api.get("/api/v1/health").await.json()["onOffer"].clone();
    let nothing = json!({"auction": 0, "onchain": 0, "direct": 0, "options": 0, "spot": 0});
    assert_eq!(counts().await, nothing);
    world.place(Side::Short, 10, 20).await;
    let request = world.offer_request(&world.short, Side::Short, 10, 20);
    world.post_offer(&world.short, request).await;
    assert_eq!(
        api.post("/api/v1/offers", offer_body(&world)).await.status,
        201
    );
    world.offer_options(OptionKind::Put, 2).await;
    world
        .place_spot(&world.spot_terms(SpotSide::Buy), COIN)
        .await;
    let everything = json!({"auction": 1, "onchain": 1, "direct": 1, "options": 2, "spot": 1});
    assert_eq!(counts().await, everything);
}

#[tokio::test]
async fn the_server_says_whether_it_has_onchain_offers() {
    for (setting, expected) in [("on", true), ("off", false)] {
        let (world, api) = world(&[("ONCHAIN_OFFERS", setting)]).await;
        let health = async || api.get("/api/v1/health").await.json();
        assert_eq!(health().await["onchainOffers"], expected);
        assert_eq!(health().await["batchAuction"], true);
        // One from before counts only where somebody can take it.
        let another = World::new(&[]);
        let request = another.offer_request(&another.short, Side::Short, 10, 20);
        another.post_offer(&another.short, request).await;
        let offers = another.app.store.offers();
        let offers = offers.iter().map(|stored| (**stored).clone()).collect();
        let records = Changes {
            offers,
            ..Changes::default()
        };
        world.app.store.save(records).unwrap();
        assert_eq!(health().await["onOffer"]["onchain"], i32::from(expected));
    }
}

#[tokio::test]
async fn an_onchain_offer_is_posted_taken_and_cancelled() {
    let (world, api) = world(&[]).await;
    let offers = "/api/v1/onchain-offers";
    let post = async || {
        let request = json!({
            "seriesId": SERIES, "side": "short", "ownerPubkey": world.short.public_key(),
            "lots": 10, "limitPremiumBps": 15, "changeAddress": world.short.address(),
            "fundingOutpoints": [world.fund(&world.short, COIN)],
        });
        let prepared = api.post(&format!("{offers}/prepare"), request).await;
        assert_eq!(prepared.status, 200, "{}", prepared.body);
        let request = &prepared.json()["prepared"]["walletConnectRequest"];
        let signed = world.short.approve(request.as_str().unwrap());
        let posted = json!({"transactionHex": signed});
        let posted = api.post(offers, posted).await;
        assert_eq!(posted.status, 201, "{}", posted.body);
        posted.json()["offer"]["id"].as_str().unwrap().to_string()
    };
    let id = post().await;
    let listed = api.get(&format!("{offers}?seriesId={SERIES}")).await.json();
    assert_eq!(listed["offers"][0]["id"], id);
    world.next_price(40_000);
    let request = json!({
        "takerPubkey": world.long.public_key(), "lots": 4,
        "fundingOutpoints": [world.fund(&world.long, COIN)],
        "changeAddress": world.long.address(),
    });
    let prepared = api
        .post(&format!("{offers}/{id}/take"), request)
        .await
        .json();
    let request = &prepared["prepared"]["walletConnectRequest"];
    let signed = world.long.approve(request.as_str().unwrap());
    let signed = json!({"signedTransactionHex": signed});
    let taken = api
        .post(&format!("{offers}/{id}/submit"), signed.clone())
        .await;
    assert_eq!(taken.json()["offer"]["terms"]["lots"], 6);
    let again = api.post(&format!("{offers}/{id}/submit"), signed).await;
    assert_eq!(again.status, 400);

    let prepared = api
        .post(&format!("{offers}/{id}/cancel"), json!({}))
        .await
        .json();
    let request = &prepared["prepared"]["walletConnectRequest"];
    let signed = world.short.approve(request.as_str().unwrap());
    let signed = json!({"signedTransactionHex": signed});
    api.post(&format!("{offers}/{id}/submit"), signed).await;
    let cancelled = api.get(&format!("{offers}/{id}")).await.json();
    assert_eq!(cancelled["offer"]["status"], "cancelled");
}

/// The coins of a trader as the page gets them.
#[tokio::test]
async fn a_coin_is_not_offered_again_once_it_was_spent_here() {
    let (world, api) = world(&[]).await;
    let coins = [10_000, 20_000].map(|satoshis| world.fund(&world.short, satoshis));
    world.chain.stop_index();
    let (txid, _) = coins[0].split_once(':').unwrap();
    let mut transaction = spending(txid, 0);
    let sources = world.chain.transaction(txid).unwrap().outputs;
    let signed = transaction.sign_p2pkh_input(0, &world.short.key, &sources);
    signed.unwrap();
    let send = json!({"signedTransactionHex": transaction.encode_hex()});
    let sent = api.post("/api/v1/chain/transactions", send).await;
    assert_eq!(sent.json()["txid"], transaction.txid(), "{}", sent.body);
    let addresses = json!({"addresses": [world.short.address()]});
    let listed = api.post("/api/v1/chain/utxos", addresses).await.json();
    let left = listed["utxos"].as_array().unwrap();
    assert_eq!((left.len(), &left[0]["satoshis"]), (1, &json!("20000")));
}

#[tokio::test]
async fn a_list_of_coins_has_an_end() {
    let (world, api) = world(&[]).await;
    let coins = |trader: &Trader, count| vec![(trader.script(), 1_000); count];
    let addresses = json!({"addresses": [world.short.address(), world.long.address()]});
    world.chain.add(payment(&coins(&world.short, 6_000)));
    world.chain.add(payment(&coins(&world.long, 4_000)));
    let listed = api.post("/api/v1/chain/utxos", addresses.clone()).await;
    assert_eq!(listed.json()["utxos"].as_array().unwrap().len(), 10_000);
    world.chain.add(payment(&coins(&world.long, 1)));
    let refused = api.post("/api/v1/chain/utxos", addresses).await;
    let reason = crate::chain::TOO_MANY_COINS.to_string();
    assert_eq!((refused.status, refused.error()), (400, reason.clone()));
    // An address counts once, however often it is named.
    let one = json!({"addresses": [world.long.address(), world.long.address()]});
    let listed = api.post("/api/v1/chain/utxos", one.clone()).await;
    assert_eq!(listed.json()["utxos"].as_array().unwrap().len(), 4_001);
    world.chain.add(payment(&coins(&world.long, 6_000)));
    let refused = api.post("/api/v1/chain/utxos", one.clone()).await;
    assert_eq!((refused.status, refused.error()), (400, reason));
    world.chain.ledger().offline = true;
    let other = json!({"addresses": [world.short.address()]});
    assert_eq!(api.post("/api/v1/chain/utxos", other).await.status, 502);
}

async fn coins_of(api: &Api, trader: &Trader) -> Vec<WalletCoin> {
    let question = json!({"addresses": [trader.address()], "tokens": true});
    let coins = api.post("/api/v1/chain/utxos", question).await.json();
    let coins = coins["utxos"].as_array().unwrap().iter();
    let owned = coins.map(|coin| WalletCoin {
        public_key: trader.public_key(),
        coin: serde_json::from_value::<Holding>(coin.clone()).unwrap(),
    });
    owned.collect()
}

/// A call from the first test dollars to its exercise, with the requests a page makes.
#[tokio::test]
async fn an_option_is_offered_bought_and_used() {
    let watcher = "02c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5";
    let (world, api) = world(&[("HEDGE_WATCH_PUBKEY", watcher)]).await;
    assert_eq!(api.get("/api/v1/health").await.json()["options"], true);
    let named = &api.get("/api/v1/options").await.json()["watchPubkey"];
    assert_eq!(named, watcher);
    let mut page = Socket::open(&api).await;
    page.event().await;
    let (options, holder) = ("/api/v1/options", &world.long);

    let faucet = faucet_locking_bytecode();
    let full = TxOutput::holding(&dollars(100_000_000), &faucet).unwrap();
    let txid = world.chain.add(payment_of(vec![full]));
    world.fund(holder, 2 * COIN);
    let assets = dollars(100_000_000);
    let coin = Holding {
        txid,
        vout: 0,
        assets,
    };
    let claim = build_claim(&coin, &coins_of(&api, holder).await).unwrap();
    let claim = json!({"signedTransactionHex": holder.sign_draft(claim)});
    let claimed = api.post("/api/v1/test-dollars", claim).await;
    assert_eq!(claimed.status, 200, "{}", claimed.body);
    assert_eq!(claimed.json()["txid"].as_str().unwrap().len(), 64);
    let refused = json!({"signedTransactionHex": "00"});
    let refused = api.post("/api/v1/test-dollars", refused).await;
    assert_eq!(refused.status, 400);
    // Tokens are only listed for those who know what to do with them.
    let coins = json!({"addresses": [holder.address()]});
    let plain = api.post("/api/v1/chain/utxos", coins).await.json();
    let plain = plain["utxos"].as_array().unwrap().clone();
    assert!(plain.iter().all(|coin| coin.get("token").is_none()));
    assert_eq!(coins_of(&api, holder).await.len(), plain.len() + 1);

    let (kind, terms) = (OptionKind::Call, world.option_terms(OptionKind::Call));
    let signed = world.sign_options(&terms, &option_collateral(kind), 2);
    let posted = api.post(options, json!({"transactionHex": signed})).await;
    assert_eq!(posted.status, 201, "{}", posted.body);
    let posted = posted.json()["options"].as_array().unwrap().clone();
    assert_eq!(posted.len(), 2);
    let offered = &posted[0];
    let id = offered["id"].as_str().unwrap();
    assert_eq!(offered["terms"], json!(terms));
    assert_eq!(
        (&offered["kind"], &offered["status"]),
        (&json!("call"), &json!("open"))
    );
    assert_eq!(offered["coin"]["satoshis"], "100000000");
    let listed = api.get(&format!("{options}?limit=5")).await.json();
    assert_eq!(listed["options"].as_array().unwrap().len(), 2);
    assert_eq!(
        api.get(&format!("{options}/{id}")).await.json()["option"],
        *offered
    );
    for expected in &posted {
        let event = page.event().await;
        assert_eq!(event, json!({"type": "option_updated", "option": expected}));
    }
    let market = api.get("/api/v1/market").await.json();
    let buy = &market["options"][0]["buy"];
    assert_eq!(
        (&buy["price"], &buy["satoshis"]),
        (&json!(601), &json!("200000000"))
    );

    let record = |answer: &Answer| serde_json::from_value(answer.json()["options"][0].clone());
    let submit = format!("{options}/submit");
    let option = [world.app.store.option(id).unwrap().option.clone()];
    let signed = json!({"signedTransactionHex": world.sign_option_take(holder, &option)});
    let bought = api.post(&submit, signed.clone()).await;
    assert_eq!(bought.status, 200, "{}", bought.body);
    let bought: crate::records::OptionRecord = record(&bought).unwrap();
    assert_eq!(bought.holder_pubkey, Some(holder.public_key()));
    assert_eq!(page.event().await["option"]["status"], "bought");
    let market = api.get("/api/v1/market").await.json();
    let last = json!({"kind": "call", "price": 601, "atMs": world.now()});
    assert_eq!(market["options"][0]["last"], last);
    assert_eq!(market["options"][0]["buy"]["satoshis"], "100000000");
    assert_eq!(api.post(&submit, signed).await.status, 400);
    let mine = format!(
        "{options}?publicKeys={},x&status=bought",
        holder.public_key()
    );
    assert_eq!(api.get(&mine).await.json()["options"], json!([bought]));
    let nobody = api.get(&format!("{options}?publicKeys=x")).await.json();
    assert_eq!(nobody["options"], json!([]));
    assert_eq!(api.get(&format!("{options}?status=none")).await.status, 400);

    // Whoever settles options asks which ones have ended, by the clock of the network.
    let ended = format!("{options}?status=bought&ended=true");
    assert_eq!(api.get(&ended).await.json()["options"], json!([]));
    let tip = world.chain.ledger().tip;
    let clock = json!({"height": tip.height, "medianTimePast": tip.median_time_past});
    assert_eq!(api.get("/api/v1/chain/tip").await.json(), clock);
    world.chain.ledger().offline = true;
    assert_eq!(api.get("/api/v1/chain/tip").await.status, 502);
    world.chain.ledger().offline = false;
    let before = world.now();
    world.set_clock(terms.expiry * 1_000);
    assert_eq!(api.get(&ended).await.json()["options"], json!([bought]));
    world.set_clock(before);

    let wallet = coins_of(&api, holder).await;
    let key = holder.public_key();
    let exercise = build_exercise(&option_coins(&[bought]), &key, &wallet).unwrap();
    let signed = json!({"signedTransactionHex": holder.sign_draft(exercise)});
    let used = api.post(&submit, signed).await;
    assert_eq!(
        used.json()["options"][0]["status"],
        "exercised",
        "{}",
        used.body
    );
    assert_eq!(page.event().await["option"]["status"], "exercised");
}

/// Quotes one lot, and does nothing about options.
fn bot_config() -> BotConfig {
    BotConfig {
        series: vec![SERIES.into()],
        lots: 1,
        mid_bps: 0,
        half_spread_bps: 25,
        take_lots: 0,
        max_fee_bps: 100,
        settle_margin_bps: None,
        settle_daily_satoshis: 0,
        shelf: None,
        long_side: None,
        stand: None,
        market: Market::default(),
        board: None,
        desk: None,
        early_close_bps: None,
        spare_coins: 0,
        gifts: None,
        network: Network::Chipnet,
    }
}

/// The reference bot with these coins next to a server, and a full faucet of
/// test dollars. Its key is there twice, to look at its coins.
fn bot_next_to(
    world: &World,
    api: &Api,
    config: BotConfig,
    coins: &[i64],
) -> (Arc<Mutex<Bot>>, Trader) {
    let full = TxOutput::holding(&dollars(100_000_000), &faucet_locking_bytecode()).unwrap();
    world.chain.add(payment_of(vec![full]));
    let owner = Trader::new(77);
    for satoshis in coins {
        world.fund(&owner, *satoshis);
    }
    let endpoint = Endpoint::parse(&format!("http://{}", api.0)).unwrap();
    let bot = Bot::new(endpoint, Trader::new(77).key, config);
    (Arc::new(Mutex::new(bot)), owner)
}

/// The reference bot next to a server, with options of `kind` that end while one
/// BCH costs `price`.
struct Keeper {
    world: World,
    bot: Arc<Mutex<Bot>>,
    owner: Trader,
    options: Vec<OptionRecord>,
    price: i64,
}

impl Keeper {
    /// Two options, and a bot with these coins that settles without a limit.
    async fn new(kind: OptionKind, price: i64, coins: &[i64], margin: Option<u32>) -> Keeper {
        Keeper::with(kind, 2, price, coins, margin, i64::MAX).await
    }

    async fn with(
        kind: OptionKind,
        count: usize,
        price: i64,
        coins: &[i64],
        margin: Option<u32>,
        daily: i64,
    ) -> Keeper {
        let (world, api) = world(&[]).await;
        let offered = world.offer_options(kind, count).await;
        let signed = world.sign_option_take(&world.long, &offered);
        let options = world.app.submit_option_spends(&signed).await.unwrap();
        let config = BotConfig {
            settle_margin_bps: margin,
            settle_daily_satoshis: daily,
            ..bot_config()
        };
        let (bot, owner) = bot_next_to(&world, &api, config, coins);
        Keeper {
            world,
            bot,
            owner,
            options,
            price,
        }
    }

    /// One more option of the same end, bought by the same holder.
    async fn add(&mut self, kind: OptionKind, dollars_in_cents: i64) {
        let world = &self.world;
        let (mut terms, mut held) = (world.option_terms(kind), option_collateral(kind));
        let sides = [&mut terms.strike, &mut held].into_iter();
        for token in sides.filter_map(|side| side.token.as_mut()) {
            token.amount = dollars_in_cents;
        }
        let offer = SubmitOfferRequest {
            transaction_hex: Some(world.sign_options(&terms, &held, 1)),
            txid: None,
        };
        let offered = world.app.submit_options(offer).await.unwrap();
        let signed = world.sign_option_take(&world.long, &offered);
        self.options
            .extend(world.app.submit_option_spends(&signed).await.unwrap());
    }

    /// What the bot has, in satoshis.
    fn wealth(&self) -> i64 {
        let coins = self.world.chain.utxos(&self.owner.script()).unwrap();
        let dollars: i64 = coins.iter().flat_map(|c| &c.token).map(|t| t.amount).sum();
        coins.iter().map(|coin| coin.satoshis).sum::<i64>() + dollars * COIN / 2 / self.price
    }

    /// One round of the bot so many seconds after the end of the options.
    async fn round(&self, seconds: i64) -> Vec<String> {
        self.round_at(seconds, seconds).await
    }

    /// One round while the network's clock and the one of the bot differ.
    async fn round_at(&self, network: i64, bot: i64) -> Vec<String> {
        let end = self.options[0].terms.expiry;
        self.world.chain.ledger().tip.median_time_past = end + network + 1;
        let clock = end + bot;
        self.world.price_at(clock, self.price);
        let oracle = self.world.app.prices.catalog[0].clone();
        let bot = self.bot.clone();
        let round = move || bot.lock().unwrap().settle_options(&oracle, clock);
        tokio::task::spawn_blocking(round).await.unwrap().unwrap()
    }

    /// How many of the options are settled.
    fn settled(&self) -> usize {
        self.payouts().iter().flatten().count()
    }

    fn now(&self) -> Vec<OptionRecord> {
        let options = self.options.iter();
        let now = options.map(|o| self.world.app.store.option(&o.id).unwrap().option.clone());
        now.collect()
    }

    /// The tokens or the satoshis each holder got.
    fn payouts(&self) -> Vec<Option<i64>> {
        let payouts = self.now().into_iter().map(|option| option.payout);
        payouts.map(|p| p.map(|assets| assets.amount())).collect()
    }
}

/// Nobody has to do anything to be paid: that is what the bot is for.
#[tokio::test(flavor = "multi_thread")]
async fn the_bot_pays_out_what_is_worth_something() {
    for (kind, price, payout) in [
        // One BCH for 400.00 when it costs 360.00: less 361.81, which is 0.5 % more and 2,000 sats.
        (OptionKind::Put, 36_000, 3_819),
        // 600.00 for one BCH when it costs 750.00: less 0.804 BCH and 2,006 sats, which is what it costs the bot.
        (OptionKind::Call, 75_000, 19_597_994),
    ] {
        let keeper = Keeper::new(kind, price, &[90_000_000; 3], Some(50)).await;
        // At first the share is all there is, and then still a quarter.
        for seconds in [0, SETTLE_SECONDS / 2] {
            assert_eq!(keeper.round(seconds).await, [""; 0]);
        }
        // Its largest coin stands behind a quote of its own.
        let order = keeper.world.order(&keeper.owner, Side::Short, 10, 15);
        let quoted = order.funding_outpoints[0].clone();
        keeper.world.app.submit_order(order).await.unwrap();
        let holder = &keeper.world.long;
        let coins = keeper.world.chain.utxos(&holder.script()).unwrap().len();

        let log = keeper.round(SETTLE_SECONDS * 7 / 10).await;
        assert_eq!(log.len(), 2, "{log:?}");
        assert!(
            log.iter().all(|line| line.starts_with("settled ")),
            "{log:?}"
        );
        assert!(keeper
            .now()
            .iter()
            .all(|o| o.status == OptionStatus::Settled));
        assert_eq!(keeper.payouts(), [Some(payout); 2]);
        let paid = keeper.world.chain.utxos(&holder.script()).unwrap();
        assert_eq!(paid.len(), coins + 2);
        let own = keeper.world.chain.utxos(&keeper.owner.script()).unwrap();
        assert!(own.iter().any(|coin| coin.outpoint() == quoted));
        // What it has now: the rest of both puts, or what is left of one claim.
        let dollars: i64 = own.iter().flat_map(|c| &c.token).map(|t| t.amount).sum();
        let expected = match kind {
            OptionKind::Put => 2 * (40_000 - payout),
            OptionKind::Call => TEST_DOLLARS_PER_CLAIM - 2 * 60_000,
        };
        assert_eq!(dollars, expected);
        assert_eq!(keeper.round(SETTLE_SECONDS * 7 / 10 + 60).await, [""; 0]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_bot_leaves_alone_what_does_not_pay() {
    let late = SETTLE_SECONDS - 60;
    // Worth nothing at the end.
    let worthless = Keeper::new(OptionKind::Put, 40_000, &[COIN], Some(50)).await;
    assert_eq!(worthless.round(late).await, [""; 0]);
    // It was told to leave options alone.
    let off = Keeper::new(OptionKind::Put, 36_000, &[COIN], None).await;
    assert_eq!(off.round(late).await, [""; 0]);
    // It has too little. It says so, and leaves them alone for ten minutes.
    let poor = Keeper::new(OptionKind::Put, 36_000, &[50_000_000], Some(50)).await;
    for (seconds, lines) in [(-601, 2), (-2, 0), (-1, 2)] {
        let log = poor.round(late + seconds).await;
        assert_eq!(log.len(), lines, "{log:?}");
        let reason = "does not hold enough BCH";
        assert!(log.iter().all(|line| line.contains(reason)), "{log:?}");
    }
    assert_eq!(poor.payouts(), [None; 2]);
}

/// Whoever locks free test dollars gets BCH for them from the bot. So there is a limit.
#[tokio::test(flavor = "multi_thread")]
async fn the_bot_pays_no_more_bch_in_a_day_than_it_may() {
    let coins = [4 * COIN];
    let window = SETTLE_SECONDS * 7 / 10;
    for (daily, settled) in [
        (99_999_999, 0),
        (100_000_000, 1),
        (199_999_999, 1),
        (200_000_000, 2),
    ] {
        let keeper = Keeper::with(OptionKind::Put, 3, 36_000, &coins, Some(50), daily).await;
        let log = keeper.round(window).await;
        assert_eq!(log.len(), 3, "{log:?}");
        assert_eq!(keeper.settled(), settled, "{daily}: {log:?}");
        let left = daily - settled as i64 * 100_000_000;
        let refused = format!("{left} are left of the bot's daily limit");
        let refusals = log.iter().filter(|line| line.contains(&refused)).count();
        assert_eq!(refusals, 3 - settled, "{log:?}");
        // The day is over 24 hours after a payment.
        keeper.round_at(window, window + 86_399).await;
        assert_eq!(keeper.settled(), settled);
        keeper.round_at(window, window + 86_400 + 600).await;
        assert_eq!(keeper.settled(), (2 * settled).min(3));
    }
    // Calls bring BCH in.
    let calls = Keeper::with(OptionKind::Call, 3, 75_000, &coins, Some(50), 0).await;
    calls.round(window).await;
    assert_eq!(calls.settled(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_bot_settles_a_few_options_in_each_round() {
    let window = SETTLE_SECONDS * 7 / 10;
    let coins = [10 * COIN];
    let keeper = Keeper::with(OptionKind::Put, 7, 36_000, &coins, Some(50), i64::MAX).await;
    for (round, settled) in [(0, 5), (1, 7), (2, 7)] {
        keeper.round(window + 30 * round).await;
        assert_eq!(keeper.settled(), settled);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_bot_settles_what_is_worth_most_first() {
    // The right to sell one BCH for 400.00 or 420.00, and to buy one for 330.00, at 360.00.
    let mut keeper =
        Keeper::with(OptionKind::Put, 1, 36_000, &[4 * COIN], Some(50), i64::MAX).await;
    keeper.add(OptionKind::Call, 33_000).await;
    keeper.add(OptionKind::Put, 42_000).await;
    let log = keeper.round(SETTLE_SECONDS * 9 / 10).await;
    assert_eq!(log.len(), 3, "{log:?}");
    // About 5,819 and 3,819 cents, and 7.9 million sats, which are 2,836 cents.
    for (line, option) in log.iter().zip([2, 0, 1]) {
        let settled = format!("settled {}", keeper.options[option].id);
        assert!(line.starts_with(&settled), "{log:?}");
    }
}

/// The index of a real chain server is a moment behind the network. The bot knows what it has sent.
#[tokio::test(flavor = "multi_thread")]
async fn old_lists_of_coins_do_not_stop_the_bot() {
    let mut keeper =
        Keeper::with(OptionKind::Put, 2, 36_000, &[4 * COIN], Some(50), i64::MAX).await;
    keeper.add(OptionKind::Call, 33_000).await;
    keeper.add(OptionKind::Call, 32_000).await;
    keeper.world.chain.stop_index();
    let log = keeper.round(SETTLE_SECONDS * 9 / 10).await;
    assert_eq!(keeper.settled(), 4, "{log:?}");
}

/// Many small coins cost more than the bot reckons with. The holder pays for that, not the bot.
#[tokio::test(flavor = "multi_thread")]
async fn the_bot_earns_its_margin_whatever_coins_it_has() {
    // 0.5% of one BCH, and of 600.00 at 750.00.
    for (kind, price, margin) in [
        (OptionKind::Put, 36_000, 500_000),
        (OptionKind::Call, 75_000, 400_000),
    ] {
        let mut payouts = Vec::new();
        for parts in [1, 100] {
            let coins = vec![2 * COIN / parts; parts as usize];
            let keeper = Keeper::with(kind, 1, price, &coins, Some(50), i64::MAX).await;
            for _ in 0..parts {
                keeper.world.fund_dollars(&keeper.owner, 80_000 / parts);
            }
            let before = keeper.wealth();
            let log = keeper.round(SETTLE_SECONDS * 7 / 10).await;
            let earned = keeper.wealth() - before;
            // At most the costs it reckons with and one cent more.
            assert!(
                (margin..margin + 5_000).contains(&earned),
                "{earned}: {log:?}"
            );
            payouts.extend(keeper.payouts());
        }
        assert!(
            payouts[1] < payouts[0] && payouts[1] > Some(0),
            "{payouts:?}"
        );
    }
}

/// A coin that a matched hedge waits for is not free, even before the bot has committed it.
#[tokio::test(flavor = "multi_thread")]
async fn the_bot_keeps_the_coins_of_matched_orders() {
    let window = SETTLE_SECONDS * 7 / 10;
    for is_matched in [false, true] {
        let keeper = Keeper::new(OptionKind::Put, 36_000, &[], Some(50)).await;
        let world = &keeper.world;
        let order = world.order(&keeper.owner, Side::Short, 10, 15);
        let promised = order.funding_outpoints[0].clone();
        if is_matched {
            world.app.submit_order(order).await.unwrap();
            world.place(Side::Long, 10, 15).await;
            world.next_price(36_000);
            let batch = world.app.run_batch(SERIES).await.unwrap().unwrap();
            assert_eq!(batch.result.matched_lots, 10);
        }
        let log = keeper.round(window).await;
        assert_eq!(log.len(), 2, "{log:?}");
        let own = world.chain.utxos(&keeper.owner.script()).unwrap();
        let is_there = own.iter().any(|coin| coin.outpoint() == promised);
        assert_eq!(is_there, is_matched, "{log:?}");
        assert_eq!(keeper.settled() > 0, !is_matched, "{log:?}");
    }
}

/// The reference bot next to a server, with a shelf of options.
struct Writer {
    world: World,
    bot: Arc<Mutex<Bot>>,
    owner: Trader,
    /// Requests of the bot whose answers get lost, as `serve_behind_proxy` has it.
    lost: Arc<Mutex<String>>,
}

/// Two options at each of two prices, for each of two end dates.
fn shelf() -> Shelf {
    Shelf {
        days: vec![1, 7],
        dollar: None,
        satoshis: 1_000_000,
        lots: 2,
        prices: 2,
        volatility: 70,
        margin_bps: 100,
        most_satoshis: 20_000_000,
    }
}

/// Two options of each kind.
fn small_shelf() -> Shelf {
    Shelf {
        days: vec![7],
        prices: 1,
        ..shelf()
    }
}

impl Writer {
    async fn new(shelf: Shelf) -> Writer {
        let (world, api) = world(&[]).await;
        let config = BotConfig {
            shelf: Some(shelf),
            ..bot_config()
        };
        let (bot, owner) = bot_next_to(&world, &api, config, &[COIN / 2; 4]);
        let writer = Writer {
            world,
            bot,
            owner,
            lost: Arc::default(),
        };
        writer.connect_to(&writer.world.app).await;
        writer
    }

    /// From now on the bot asks this server.
    async fn connect_to(&self, app: &Arc<App>) {
        let endpoint = serve_behind_proxy(app, self.lost.clone()).await;
        self.bot.lock().unwrap().api = endpoint;
    }

    /// The bot starts anew, and remembers nothing.
    fn restart(&self) {
        let mut bot = self.bot.lock().unwrap();
        let config = BotConfig {
            shelf: bot.config.shelf.clone(),
            ..bot_config()
        };
        *bot = Bot::new(bot.api.clone(), Trader::new(77).key, config);
    }

    /// The answers to these requests get lost from now on, or to none.
    fn lose(&self, requests: &str) {
        *self.lost.lock().unwrap() = requests.into();
    }

    fn change(&self, change: impl FnOnce(&mut BotConfig)) {
        change(&mut self.bot.lock().unwrap().config);
    }

    /// One round a minute after the last price, with BCH at this one.
    async fn round(&self, price: i64) -> Vec<String> {
        let time = self.world.next_price(price).message.timestamp;
        self.round_at(time, price).await
    }

    async fn round_at(&self, time: i64, price: i64) -> Vec<String> {
        self.world.price_at(time, price);
        self.round_without_news(time).await.unwrap()
    }

    /// One round with the last price that the server has.
    async fn round_without_news(&self, time: i64) -> Result<Vec<String>, String> {
        let oracle = self.world.app.prices.catalog[0].clone();
        let bot = self.bot.clone();
        let round = move || bot.lock().unwrap().write_options(&oracle, time);
        tokio::task::spawn_blocking(round).await.unwrap()
    }

    fn options(&self, status: OptionStatus) -> Vec<OptionRecord> {
        self.options_on(&self.world.app, status)
    }

    fn options_on(&self, app: &App, status: OptionStatus) -> Vec<OptionRecord> {
        let own = OptionsQuery {
            status: Some(status),
            public_keys: Some(self.owner.public_key()),
            ..OptionsQuery::default()
        };
        app.list_options(&own)
    }

    fn on_offer(&self, kind: OptionKind) -> Vec<OptionRecord> {
        let mut offers = self.options(OptionStatus::Open);
        offers.retain(|offer| offer.kind == kind);
        offers
    }

    /// Satoshis and dollars of the bot, with those in its offers.
    fn wealth(&self) -> (i64, i64) {
        let own = self.world.wallet(&self.owner).into_iter();
        let offered = self.options(OptionStatus::Open).into_iter();
        let coins = own.map(|c| c.coin).chain(offered.map(|o| o.coin));
        let assets: Vec<_> = coins.map(|coin| coin.assets).collect();
        let dollars = assets.iter().filter_map(|held| held.token.as_ref());
        let satoshis = assets.iter().map(|held| held.satoshis).sum();
        (satoshis, dollars.map(|token| token.amount).sum())
    }

    /// Somebody buys these offers.
    async fn sell(&self, offers: &[OptionRecord]) -> Vec<OptionRecord> {
        let world = &self.world;
        let signed = world.sign_option_take(&world.long, offers);
        world.app.submit_option_spends(&signed).await.unwrap()
    }
}

fn all_begin_with(log: &[String], start: &str) -> bool {
    log.iter().all(|line| line.starts_with(start))
}

/// How each line of the log begins, and in the place of how many offers new ones
/// came, for those that say so.
fn outline(log: &[String]) -> Vec<(&str, Option<usize>)> {
    let lines = log.iter().map(|line| {
        let start = ["wrote", "write", "took back", "take back"];
        let start = start.into_iter().find(|start| line.starts_with(start));
        let replaced = line.split_once(" in the place of ");
        let replaced = replaced.map(|(_, rest)| rest.split(' ').next().unwrap());
        let replaced = replaced.map(|count| count.parse().unwrap());
        (start.unwrap_or(line), replaced)
    });
    lines.collect()
}

/// The market for options has two sides because of this.
#[tokio::test(flavor = "multi_thread")]
async fn the_bot_keeps_puts_and_calls_on_offer() {
    let writer = Writer::new(shelf()).await;
    let before = writer.wealth();
    // Six transactions in a round at most.
    for (lines, offers) in [(6, 12), (2, 16), (0, 16)] {
        let log = writer.round(40_000).await;
        assert_eq!(log.len(), lines, "{log:?}");
        assert!(all_begin_with(&log, "wrote 2 options to "), "{log:?}");
        assert_eq!(writer.options(OptionStatus::Open).len(), offers);
    }
    // The dollars came from the faucet. The rest are eight miner fees and the claim.
    let (satoshis, dollars) = writer.wealth();
    assert_eq!(dollars, before.1 + TEST_DOLLARS_PER_CLAIM);
    assert!((0..10_000).contains(&(before.0 - satoshis)), "{satoshis}");

    let market = writer.world.app.market();
    assert_eq!(market.options.len(), 2);
    for end in &market.options {
        let (sell, buy) = (end.book.sell.as_ref(), end.book.buy.as_ref());
        let (sell, buy) = (sell.unwrap().price, buy.unwrap().price);
        assert!(sell < 400.0 && buy > 400.0, "{sell} and {buy}");
        // The week costs more than the day, because more can happen.
        assert!((0.03..0.15).contains(&((buy - sell) / 400.0)));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn new_offers_follow_the_price_in_the_place_of_the_old_ones() {
    let writer = Writer::new(shelf()).await;
    for _ in 0..2 {
        writer.round(40_000).await;
    }
    let old = writer.options(OptionStatus::Open);
    let before = writer.wealth();
    let first = writer.round(41_200).await;
    assert_eq!(first.len(), 6, "{first:?}");
    // The first put and the first call take the place of all that got too cheap or too dear.
    let replaced = [6, 0, 8, 0, 0, 0].map(|old| ("wrote", Some(old)));
    assert_eq!(outline(&first), replaced, "{first:?}");
    // Two puts still earn enough, at a price that is not one of the nearest any more.
    let gone = writer.options(OptionStatus::Cancelled);
    let new = writer.options(OptionStatus::Open);
    let is_there = |offer: &&OptionRecord| new.iter().any(|o| o.id == offer.id);
    let left: Vec<_> = old.iter().filter(is_there).collect();
    assert_eq!((gone.len(), left.len()), (14, 2));
    assert!(left.iter().all(|offer| offer.kind == OptionKind::Put));
    for option in gone {
        assert!(old.iter().any(|offer| offer.id == option.id));
        let closed_by = option.closed_txid.unwrap();
        assert!(new.iter().any(|offer| offer.coin.txid == closed_by));
    }
    assert_eq!(writer.round(41_200).await.len(), 2);
    assert_eq!(writer.round(41_200).await, [""; 0]);
    assert_eq!(writer.options(OptionStatus::Open).len(), 18);
    // Nothing got lost but miner fees.
    let after = writer.wealth();
    assert_eq!(after.1, before.1);
    let lost = before.0 - after.0;
    assert!((0..13_500).contains(&lost), "{lost}");
    // A small move is not worth a fee.
    assert_eq!(writer.round(41_250).await, [""; 0]);
}

/// The dollars of old puts pay for the new ones. The faucet only gives what is missing.
#[tokio::test(flavor = "multi_thread")]
async fn the_bot_asks_for_no_more_test_dollars_than_it_needs() {
    let writer = Writer::new(small_shelf()).await;
    let world = &writer.world;
    let faucet = || {
        let coins = world.chain.utxos(&faucet_locking_bytecode()).unwrap();
        coins[0].token.as_ref().unwrap().amount
    };
    let full = faucet();
    writer.round(40_000).await;
    assert_eq!(faucet(), full - TEST_DOLLARS_PER_CLAIM);
    let wallet = world.wallet(&writer.owner);
    let dollars = wallet.iter().find(|c| c.coin.assets.token.is_some());
    let Holding { txid, vout, .. } = &dollars.unwrap().coin;
    world.chain.add(spending(txid, *vout));
    // Two puts of 4.00 become two of 3.60, and then two of 4.40.
    for (price, claims) in [(36_000, 1), (44_000, 2)] {
        let log = writer.round(price).await;
        assert_eq!(log.len(), 2, "{log:?}");
        assert!(all_begin_with(&log, "wrote 2 options"), "{log:?}");
        assert_eq!(faucet(), full - claims * TEST_DOLLARS_PER_CLAIM);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_offer_of_the_bot_ends_by_itself_and_is_written_anew_before() {
    let writer = Writer::new(small_shelf()).await;
    writer.round(40_000).await;
    let offers = writer.options(OptionStatus::Open);
    let end = offers[0].terms.offer_end;
    assert_eq!(offers.len(), 4);
    assert!(offers.iter().all(|offer| offer.terms.offer_end == end));
    assert_eq!(writer.round_at(end - 5_400, 40_000).await, [""; 0]);
    let log = writer.round_at(end - 5_399, 40_000).await;
    assert_eq!(log.len(), 2, "{log:?}");
    let offers = writer.options(OptionStatus::Open);
    assert_eq!(offers.len(), 4);
    assert!(offers.iter().all(|o| o.terms.offer_end == end + 16_201));
}

/// Whoever knows the price could take what is too cheap by now. But a server that
/// has just started has none for a moment, and taking everything back costs fees.
#[tokio::test(flavor = "multi_thread")]
async fn the_bot_offers_nothing_ten_minutes_after_the_last_price() {
    let writer = Writer::new(small_shelf()).await;
    let count = |status| writer.options(status).len();
    writer.lose("GET /api/v1/oracles");
    let time = writer.world.next_price(40_000).message.timestamp;
    assert!(writer.round_without_news(time).await.is_err());
    writer.lose("");
    assert_eq!(writer.round_without_news(time).await.unwrap().len(), 2);
    writer.lose("GET /api/v1/oracles");
    let log = writer.round_without_news(time + 600).await;
    assert_eq!(log.unwrap(), [""; 0]);
    assert_eq!(count(OptionStatus::Open), 4);
    // The server has the same price again, but it is too old by now.
    writer.lose("");
    let log = writer.round_without_news(time + 601).await.unwrap();
    assert_eq!(log.len(), 3, "{log:?}");
    assert!(log[0].starts_with("nothing is on offer without a price"));
    assert!(all_begin_with(&log[1..], "took back 2 options"), "{log:?}");
    assert_eq!(count(OptionStatus::Cancelled), 4);
    assert!(writer.round_without_news(time + 602).await.is_err());
    writer.round_at(time + 660, 40_000).await;
    assert_eq!(count(OptionStatus::Open), 4);

    // It starts anew together with a server that has no price yet.
    writer.restart();
    writer.lose("GET /api/v1/oracles");
    let time = time + 720;
    for seconds in [0, 599] {
        assert!(writer.round_without_news(time + seconds).await.is_err());
        assert_eq!(count(OptionStatus::Open), 4);
    }
    let log = writer.round_without_news(time + 600).await.unwrap();
    assert_eq!(log.len(), 3, "{log:?}");
    assert_eq!(count(OptionStatus::Open), 0);
    // Once it has heard a price, it goes by the age of that alone.
    writer.lose("");
    writer.round_at(time + 660, 40_000).await;
    writer.restart();
    let last_look = time + 660 + 540;
    assert_eq!(writer.round_without_news(last_look).await.unwrap(), [""; 0]);
    let log = writer.round_without_news(last_look + 61).await.unwrap();
    assert_eq!(log.len(), 3, "{log:?}");
}

/// The bot forgets what is refused, so an answer that changes with the next price must not be one.
#[tokio::test]
async fn a_server_without_a_price_refuses_no_option() {
    let world = World::new(&[]);
    let server = world.fresh_server(&[]);
    let api = Api(serve(&server).await);
    let kind = OptionKind::Call;
    let signed = world.sign_options(&world.option_terms(kind), &option_collateral(kind), 1);
    let post = || api.post("/api/v1/options", json!({ "transactionHex": signed }));
    let answer = post().await;
    assert_eq!(answer.status, 503);
    assert!(
        answer.error().contains("no dollar price"),
        "{}",
        answer.body
    );
    let price = world.next_price(40_000);
    server.prices.seed(&world.oracle.public_key_hex(), &[price]);
    assert_eq!(post().await.status, 201);
}

/// Nobody looks after the offers of a bot that writes none any more.
#[tokio::test(flavor = "multi_thread")]
async fn a_bot_that_is_to_write_none_takes_its_offers_back() {
    let writer = Writer::new(shelf()).await;
    for _ in 0..2 {
        writer.round(40_000).await;
    }
    writer.sell(&writer.on_offer(OptionKind::Call)[..1]).await;
    assert_eq!(writer.options(OptionStatus::Open).len(), 15);
    writer.change(|config| config.shelf = None);
    // It needs no price for that.
    let hours_later = writer.world.now() / 1_000 + 7_200;
    for lines in [6, 2, 0] {
        let log = writer.round_without_news(hours_later).await.unwrap();
        assert_eq!(log.len(), lines, "{log:?}");
        assert!(all_begin_with(&log, "took back "), "{log:?}");
    }
    assert_eq!(writer.options(OptionStatus::Open), []);
    assert_eq!(writer.options(OptionStatus::Cancelled).len(), 15);
    assert_eq!(writer.options(OptionStatus::Bought).len(), 1);
}

/// Somebody can buy an offer through another server. What is left beside it
/// counts, and goes a minute later.
#[tokio::test(flavor = "multi_thread")]
async fn a_sale_that_the_server_has_not_seen_does_not_break_the_limit() {
    let writer = Writer::new(Shelf {
        prices: 2,
        most_satoshis: 2_000_000,
        ..small_shelf()
    })
    .await;
    let world = &writer.world;
    writer.round(40_000).await;
    let calls = writer.on_offer(OptionKind::Call);
    let bought = world.sign_option_take(&world.long, &calls[..1]);
    world.chain.add(Transaction::decode_hex(&bought).unwrap());
    let time = world.next_price(44_000).message.timestamp;
    let log = writer.round_at(time, 44_000).await;
    let expected = [("wrote", Some(2)), ("write", None), ("take back", None)];
    assert_eq!(outline(&log), expected, "{log:?}");

    world.app.refresh_options().await;
    assert_eq!(writer.options(OptionStatus::Bought).len(), 1);
    assert_eq!(writer.round_at(time + 59, 44_000).await, [""; 0]);
    let log = writer.round_at(time + 60, 44_000).await;
    assert_eq!(outline(&log), [("wrote", Some(1))], "{log:?}");
    assert!(log[0].starts_with("wrote 1 options to buy"), "{log:?}");
    assert_eq!(writer.on_offer(OptionKind::Call).len(), 1);
}

/// The chain takes a transaction, and then nobody can say so. The bot sends the
/// same one again, and makes no other in its place.
#[tokio::test(flavor = "multi_thread")]
async fn what_nobody_has_confirmed_is_sent_again() {
    let writer = Writer::new(small_shelf()).await;
    let (world, chain) = (&writer.world, &writer.world.chain);
    world.fund_dollars(&writer.owner, 100_000);
    let loses_the_next = |is_so| {
        let mut ledger = chain.ledger();
        ledger.offline = false;
        (ledger.loses_answers, ledger.leaves_after_sending) = (is_so, is_so);
    };
    loses_the_next(true);
    let time = world.next_price(40_000).message.timestamp;
    let log = writer.round_at(time, 40_000).await;
    let unclear = "it is not clear whether the bot wrote 2 options to sell";
    assert!(log.len() == 1 && log[0].starts_with(unclear), "{log:?}");
    let log = writer.round_at(time + 30, 40_000).await;
    let waits = "no new options while it is not clear what became of others";
    assert!(log.len() == 1 && log[0].starts_with(waits), "{log:?}");
    assert_eq!(writer.options(OptionStatus::Open), []);
    assert_eq!(chain.ledger().sent.len(), 1);

    loses_the_next(false);
    let log = writer.round_at(time + 60, 40_000).await;
    assert_eq!(outline(&log), [("wrote", Some(0))], "{log:?}");
    assert!(log[0].contains("to buy"), "{log:?}");
    assert_eq!(chain.ledger().sent.len(), 2);
    assert_eq!(writer.on_offer(OptionKind::Put).len(), 2);

    // Meanwhile it still takes back what has a bad price by now.
    loses_the_next(true);
    let log = writer.round_at(time + 90, 44_000).await;
    assert!(log.len() == 1 && log[0].starts_with(unclear), "{log:?}");
    loses_the_next(false);
    writer.lose("POST /api/v1/options");
    let log = writer.round_at(time + 120, 44_000).await;
    assert!(log[0].starts_with(waits), "{log:?}");
    let back = log.iter().filter(|line| line.starts_with("took back 2"));
    assert_eq!(back.count(), 1, "{log:?}");
    assert_eq!(writer.on_offer(OptionKind::Call), []);
    writer.lose("");
    let log = writer.round_at(time + 150, 44_000).await;
    assert_eq!(outline(&log), [("wrote", Some(0))], "{log:?}");
    let kinds = [OptionKind::Put, OptionKind::Call];
    assert_eq!(kinds.map(|kind| writer.on_offer(kind).len()), [2, 2]);
}

/// The server has them all, but the bot never hears that.
#[tokio::test(flavor = "multi_thread")]
async fn lost_answers_do_not_lead_to_more_offers() {
    let writer = Writer::new(shelf()).await;
    writer.lose("POST /api/v1/options");
    for written in 1..=8 {
        let log = writer.round(40_000).await;
        let unclear = "it is not clear whether the bot wrote";
        assert!(log.len() == 1 && log[0].starts_with(unclear), "{log:?}");
        assert_eq!(writer.options(OptionStatus::Open).len(), 2 * written);
    }
    assert_eq!(writer.round(40_000).await, [""; 0]);
}

/// Otherwise the bot would write the same number once more, and sell more than it may.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_with_older_data_hears_of_the_options_again() {
    let writer = Writer::new(Shelf {
        most_satoshis: 2_000_000,
        ..small_shelf()
    })
    .await;
    let world = &writer.world;
    let sent = || world.chain.ledger().sent.len();
    writer.round(40_000).await;
    let offers = writer.on_offer(OptionKind::Call);
    writer.sell(&offers[..1]).await;
    let knows_all = |app: &App| {
        let counts = [OptionStatus::Open, OptionStatus::Bought];
        let counts = counts.map(|status| writer.options_on(app, status).len());
        assert_eq!(counts, [3, 1]);
    };
    let before = sent();
    let restored = world.another_server(&[]);
    writer.connect_to(&restored).await;
    assert_eq!(writer.round(40_000).await, [""; 0]);
    knows_all(&restored);
    assert_eq!(sent(), before);

    // The offers are renewed, and the one that was sold has ended as an offer.
    let end = offers[0].terms.offer_end;
    let log = writer.round_at(end - 5_399, 40_000).await;
    let renewed = [("wrote", Some(2)), ("wrote", Some(1))];
    assert_eq!(outline(&log), renewed, "{log:?}");
    let before = sent();
    let restored = world.another_server(&[]);
    writer.connect_to(&restored).await;
    assert_eq!(writer.round_at(end, 40_000).await, [""; 0]);
    knows_all(&restored);
    assert_eq!(sent(), before);
}

/// Without test dollars there are no puts. The calls do not wait for them.
#[tokio::test(flavor = "multi_thread")]
async fn what_the_bot_cannot_pay_for_does_not_hold_up_the_rest() {
    let writer = Writer::new(Shelf {
        prices: 7,
        lots: 1,
        ..small_shelf()
    })
    .await;
    let chain = &writer.world.chain;
    let faucet = chain.utxos(&faucet_locking_bytecode()).unwrap().remove(0);
    chain.add(spending(&faucet.txid, faucet.vout));
    for (lines, calls) in [(13, 6), (8, 7), (7, 7)] {
        let log = writer.round(40_000).await;
        assert_eq!(log.len(), lines, "{log:?}");
        assert_eq!(writer.on_offer(OptionKind::Call).len(), calls);
    }
}

/// What the bot pays for a put of its own comes back to it.
#[tokio::test(flavor = "multi_thread")]
async fn its_own_puts_do_not_count_as_bch_that_the_bot_pays() {
    let writer = Writer::new(small_shelf()).await;
    let world = &writer.world;
    writer.round(40_000).await;
    let own = writer.sell(&writer.on_offer(OptionKind::Put)).await;
    // Somebody else wrote one for a whole BCH, which ends later.
    let mut terms = world.option_terms(OptionKind::Put);
    terms.expiry = own[0].terms.expiry + 20_000;
    let offer = SubmitOfferRequest {
        transaction_hex: Some(world.sign_options(&terms, &option_collateral(terms.kind()), 1)),
        txid: None,
    };
    let other = world.app.submit_options(offer).await.unwrap();
    writer.sell(&other).await;
    writer.change(|config| config.settle_margin_bps = Some(50));
    // It settles its own without any BCH for others, and then has all of that left.
    for (end, daily, settled) in [
        (own[0].terms.expiry, 0, 2),
        (terms.expiry, terms.strike.satoshis, 1),
    ] {
        writer.change(|config| config.settle_daily_satoshis = daily);
        let clock = end + SETTLE_SECONDS * 8 / 10;
        world.chain.ledger().tip.median_time_past = clock + 1;
        world.price_at(clock, 36_000);
        let oracle = world.app.prices.catalog[0].clone();
        let bot = writer.bot.clone();
        let round = move || bot.lock().unwrap().settle_options(&oracle, clock);
        let log = tokio::task::spawn_blocking(round).await.unwrap().unwrap();
        assert_eq!(log.len(), settled, "{log:?}");
        assert!(all_begin_with(&log, "settled "), "{log:?}");
    }
}

/// A buyer who uses every option at once could take all BCH of the bot for free test dollars.
#[tokio::test(flavor = "multi_thread")]
async fn sold_options_and_those_used_within_a_day_count() {
    let writer = Writer::new(Shelf {
        most_satoshis: 3_000_000,
        ..small_shelf()
    })
    .await;
    let calls = |log: Vec<String>| {
        let of_calls = log.into_iter().filter(|line| line.contains("to buy"));
        of_calls.collect::<Vec<_>>()
    };
    assert_eq!(writer.round(40_000).await.len(), 2);
    let mut sold = writer.sell(&writer.on_offer(OptionKind::Call)).await;
    // Only one more fits.
    let log = calls(writer.round(40_000).await);
    assert!(
        log.len() == 1 && all_begin_with(&log, "wrote 1 options"),
        "{log:?}"
    );
    sold.extend(writer.sell(&writer.on_offer(OptionKind::Call)).await);
    assert_eq!(sold.len(), 3);
    assert_eq!(writer.round(40_000).await, [""; 0]);

    let (world, holder) = (&writer.world, &writer.world.long);
    world.fund_dollars(holder, 200_000);
    let wallet = world.wallet(holder);
    let draft = build_exercise(&option_coins(&sold), &holder.public_key(), &wallet);
    let signed = holder.sign_draft(draft.unwrap());
    world.app.submit_option_spends(&signed).await.unwrap();
    assert_eq!(writer.options(OptionStatus::Exercised).len(), 3);
    assert_eq!(writer.round(40_000).await, [""; 0]);
    // The first two were written a day ago, and then the last one.
    let written = |n: usize| sold[n].created_at_ms / 1_000;
    assert!(written(0) == written(1) && written(1) < written(2));
    for (time, options) in [
        (written(0) + 86_399, None),
        (written(0) + 86_400, Some("wrote 2 options")),
        (written(2) + 86_399, None),
    ] {
        let log = calls(writer.round_at(time, 40_000).await);
        assert_eq!(log.len(), options.iter().count(), "{log:?}");
        assert!(all_begin_with(&log, options.unwrap_or_default()));
    }
}

/// Strangers can write options in its name. They neither take its room nor hold it up.
#[tokio::test(flavor = "multi_thread")]
async fn the_bot_minds_only_the_options_it_wrote_itself() {
    let writer = Writer::new(Shelf {
        most_satoshis: 2_000_000,
        ..small_shelf()
    })
    .await;
    let (world, stranger) = (&writer.world, &writer.world.third);
    for kind in [OptionKind::Put, OptionKind::Call] {
        world.fund(stranger, 3 * COIN);
        world.fund_dollars(stranger, 100_000);
        let mut terms = world.option_terms(kind);
        terms.writer_pubkey = writer.owner.public_key();
        let wallet = world.wallet(stranger);
        let draft = build_offers(&terms, &option_collateral(kind), 2, &[], &wallet);
        let offer = SubmitOfferRequest {
            transaction_hex: Some(stranger.sign_draft(draft.unwrap())),
            txid: None,
        };
        let foreign = world.app.submit_options(offer).await.unwrap();
        writer.sell(&foreign[..1]).await;
    }
    let log = writer.round(40_000).await;
    assert_eq!(log.len(), 2, "{log:?}");
    assert!(all_begin_with(&log, "wrote 2 options"), "{log:?}");
    assert_eq!(writer.options(OptionStatus::Open).len(), 6);
    assert_eq!(writer.round(40_000).await, [""; 0]);
}

/// After a restart with a lower limit there may be nothing to put in the place of old offers.
#[tokio::test(flavor = "multi_thread")]
async fn offers_that_nothing_replaces_go_back() {
    let writer = Writer::new(small_shelf()).await;
    writer.round(40_000).await;
    writer.sell(&writer.on_offer(OptionKind::Call)).await;
    writer.round(40_000).await;
    let before = writer.wealth();
    writer.bot.lock().unwrap().config.shelf = Some(Shelf {
        most_satoshis: 2_000_000,
        ..small_shelf()
    });
    let log = writer.round(44_000).await;
    assert_eq!(log.len(), 2, "{log:?}");
    assert!(log[0].starts_with("wrote 2 options to sell"), "{log:?}");
    assert!(log[1].starts_with("took back 2 options from "), "{log:?}");
    assert_eq!(writer.on_offer(OptionKind::Call), []);
    assert_eq!(writer.on_offer(OptionKind::Put).len(), 2);
    assert!((0..5_000).contains(&(before.0 - writer.wealth().0)));
    assert_eq!(writer.round(44_000).await, [""; 0]);
}

/// An old offer that cannot be spent, because its transaction is gone, does not
/// keep the bot from writing new ones.
#[tokio::test(flavor = "multi_thread")]
async fn an_offer_that_is_gone_does_not_hold_up_new_ones() {
    let writer = Writer::new(small_shelf()).await;
    writer.round(40_000).await;
    let lost = writer.on_offer(OptionKind::Call);
    writer.world.chain.forget(&lost[0].coin.txid);
    let time = writer.world.next_price(44_000).message.timestamp;
    let (failed, tried) = (("write", None), ("take back", None));
    for (seconds, expected) in [
        (0, vec![("wrote", Some(2)), failed, tried]),
        (30, vec![("wrote", Some(0))]),
        // It tries them again after a minute.
        (59, vec![]),
        (60, vec![tried]),
        (61, vec![]),
    ] {
        let log = writer.round_at(time + seconds, 44_000).await;
        assert_eq!(outline(&log), expected, "{log:?}");
    }
    assert_eq!(writer.on_offer(OptionKind::Call).len(), 4);
}

#[tokio::test]
async fn a_client_that_hangs_up_stops_nothing() {
    let (world, api) = world(&[]).await;
    let request = world.offer_request(&world.short, Side::Short, 10, 15);
    let prepared = world.app.prepare_offer(request).await.unwrap();
    let signed = world.short.approve(&prepared.wallet_connect_request);
    let body = json!({"transactionHex": signed}).to_string();
    // The request has to wait for this.
    let busy = world.app.locks.lock("onchain-offers").await;
    let mut stream = TcpStream::connect(api.0).await.unwrap();
    let head = format!(
        "POST /api/v1/onchain-offers HTTP/1.1\r\nhost: x\r\ncontent-length: {}\r\n\r\n",
        body.len()
    );
    let request = head + &body;
    stream.write_all(request.as_bytes()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    drop(stream);
    tokio::time::sleep(Duration::from_millis(200)).await;
    drop(busy);
    let listed = async {
        while world.app.store.offers().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(Duration::from_secs(10), listed).await.unwrap();
    assert_eq!(world.chain.ledger().sent.len(), 1);
}

#[tokio::test]
async fn a_simulation_shows_what_the_contract_will_be() {
    let (world, api) = world(&[]).await;
    let contract = world.new_contract(WEEK).await;
    let terms = json!({
        "oraclePublicKey": world.oracle.public_key_hex(), "mode": "hedge", "side": "short",
        "collateralBch": 1, "lowLiquidationPriceMultiplier": 0.75,
        "highLiquidationPriceMultiplier": 10, "durationInSeconds": WEEK,
    });
    let simulated = api.post("/api/v1/simulate", terms.clone()).await.json();
    let expected = json!(contract);
    for field in [
        "nominalUnits",
        "shortInputSatoshis",
        "longInputSatoshis",
        "lowLiquidationPrice",
    ] {
        let text = |value: &Value| value.to_string().replace('"', "");
        assert_eq!(text(&simulated[field]), text(&expected[field]), "{field}");
    }
    assert_eq!(
        simulated["totalDevFeeSatoshis"],
        expected["totalDevFeeSatoshis"]
    );

    // Whatever numbers arrive, there is an answer.
    let fields = [
        "collateralBch",
        "lowLiquidationPriceMultiplier",
        "highLiquidationPriceMultiplier",
        "durationInSeconds",
        "makerPremiumBps",
        "startPriceOverride",
    ];
    for (index, first) in fields.iter().enumerate() {
        for second in &fields[index + 1..] {
            for a in [-1e308, -1.0, 0.0, 1e-12, 1e18, 1e308] {
                for b in [-1e308, -1.0, 0.0, 1e-12, 1e18, 1e308] {
                    let mut terms = terms.clone();
                    (terms[first], terms[second]) = (json!(a), json!(b));
                    let request = serde_json::from_value(terms).unwrap();
                    let _ = world.app.simulate(request).await;
                }
            }
        }
    }
}

#[tokio::test]
async fn the_page_and_the_archived_documents_are_served() {
    let dir = TempDir::new();
    let (page, archive) = (dir.path().join("page"), dir.path().join("archive"));
    std::fs::create_dir_all(page.join("assets")).unwrap();
    std::fs::create_dir_all(&archive).unwrap();
    std::fs::write(page.join("index.html"), "the page").unwrap();
    std::fs::write(page.join("assets/app.js"), "the code").unwrap();
    std::fs::write(archive.join("paper.txt"), "the paper").unwrap();
    let text = |path: &std::path::Path| path.to_str().unwrap().to_string();
    let (_, api) = world(&[
        ("SERVE_WEB_DIST", "true"),
        ("WEB_DIST_DIR", &text(&page)),
        ("DOCS_ARCHIVE_DIR", &text(&archive)),
    ])
    .await;
    for (path, expected) in [
        ("/", "the page"),
        ("/offers/new", "the page"),
        ("/assets/app.js", "the code"),
        ("/docs/archive/paper.txt", "the paper"),
        ("/../../../../etc/hostname", "the page"),
    ] {
        let answer = api.get(path).await;
        assert_eq!(
            (answer.status, answer.body.as_str()),
            (200, expected),
            "{path}"
        );
        assert_eq!(answer.header("x-frame-options"), Some("DENY"));
    }
    assert_eq!(api.get("/api/v1/nothing").await.status, 404);
    assert_eq!(api.get("/docs/archive/none").await.status, 404);
}

// -- events -----------------------------------------------------------------

/// The page's end of a WebSocket, as far as the tests need one.
struct Socket(TcpStream);

impl Socket {
    async fn open(api: &Api) -> Socket {
        let mut stream = TcpStream::connect(api.0).await.unwrap();
        let request = "GET /ws HTTP/1.1\r\nhost: x\r\nconnection: Upgrade\r\nupgrade: websocket\r\n\
                       sec-websocket-version: 13\r\nsec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n";
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(stream.read_u8().await.unwrap());
        }
        let head = String::from_utf8(head).unwrap();
        assert!(head.starts_with("HTTP/1.1 101"), "{head}");
        Socket(stream)
    }

    /// The kind and the content of the next message.
    async fn next(&mut self) -> (u8, Vec<u8>) {
        let kind = self.0.read_u8().await.unwrap() & 0x0f;
        let length = match self.0.read_u8().await.unwrap() {
            126 => self.0.read_u16().await.unwrap().into(),
            127 => self.0.read_u64().await.unwrap(),
            short => short.into(),
        };
        let mut content = vec![0; length as usize];
        self.0.read_exact(&mut content).await.unwrap();
        (kind, content)
    }

    async fn event(&mut self) -> Value {
        let (kind, content) = self.next().await;
        assert_eq!(kind, 1);
        serde_json::from_slice(&content).unwrap()
    }
}

#[tokio::test]
async fn pages_hear_what_happens() {
    let (world, api) = world(&[("WS_MAX_PER_IP", "1")]).await;
    let mut page = Socket::open(&api).await;
    let hello = page.event().await;
    assert_eq!(hello["type"], "hello");
    assert_eq!(hello["ticks"][0]["priceValue"], 40_000);
    let contract = world.new_contract(WEEK).await;
    assert_eq!(page.event().await["type"], "offer_created");
    let matched = page.event().await;
    assert_eq!(matched["type"], "offer_matched");
    assert_eq!(
        matched["contract"]["contractAddress"],
        contract.contract_address
    );
    assert!(matched["contract"]["devFeeOutputs"][0]
        .get("address")
        .is_none());

    // One connection per address is the limit here; the next one is told so.
    let (kind, content) = Socket::open(&api).await.next().await;
    assert_eq!((kind, &content[..2]), (8, &1008u16.to_be_bytes()[..]));
    assert!(content.ends_with(b"Too many connections."));
    drop(page);
    let reopened = timeout(Duration::from_secs(5), async {
        while Socket::open(&api).await.next().await.0 != 1 {}
    });
    reopened
        .await
        .expect("the place of a page that left is free");
}

#[tokio::test]
async fn a_message_that_is_too_large_ends_the_connection() {
    let (_, api) = world(&[]).await;
    let mut page = Socket::open(&api).await;
    page.event().await;
    // Text from a page is masked, here with zeros.
    let length = MAX_FRAME_BYTES as u16 + 1;
    let head = [&[0x81, 0x80 | 126][..], &length.to_be_bytes(), &[0; 4]].concat();
    page.0.write_all(&head).await.unwrap();
    page.0.write_all(&vec![b'a'; length.into()]).await.unwrap();
    let mut rest = Vec::new();
    let ended = timeout(Duration::from_secs(5), page.0.read_to_end(&mut rest)).await;
    assert!(ended.is_ok());
}

#[path = "bot_tests.rs"]
mod bot;
#[path = "solver_tests.rs"]
mod solver;
