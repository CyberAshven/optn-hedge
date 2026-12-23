//! The whole service: over HTTP for whoever reads it, and with other relays and
//! exchanges that are made up.

use super::*;
use crate::prices::{OraclePrice, Prices, MAX_HISTORY};
use crate::testing::{serve, sign_price};
use optn_core::oracle::catalog_with;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

/// The key of 32 times 42, which signs in the tests.
const WIF: &str = "Kxdg27EKNFosNXEqeLQqx7Ayaa3Uaf54e8yph8ECAb3v6fQjJ6tV";
const NOW: i64 = feeds::tests::NOW;
const SECONDS: i64 = NOW / 1_000;

fn config(settings: &[(&str, &str)]) -> Result<Config> {
    Config::from_settings(|name| {
        let found = settings.iter().find(|(key, _)| *key == name);
        found.map(|(_, value)| value.to_string())
    })
}

const OWN_ORACLE: [(&str, &str); 6] = [
    ("OPTN_ORACLE_PRIVATE_KEY_WIF", WIF),
    ("ORACLE_ENDING_TIMESTAMP", "1900000000"),
    ("ORACLE_SIGNER_ALLOW_FRESH_START", "true"),
    ("ORACLE_PUBLIC_RELAY_URL", "https://oracle.example.org/"),
    ("CHAINLINK_BSC_RPC_URLS", "chainlink"),
    ("UPSTREAM_ORACLE_RELAY_URL", "off"),
];

/// A service whose clock and whose view of the world the test sets.
struct World {
    service: Arc<Service>,
    clock: Arc<AtomicI64>,
    /// What one BCH costs on every exchange; 0 when none of them answers.
    dollars: Arc<AtomicI64>,
    relay: Arc<Relay>,
    node: Arc<FakeNode>,
}

#[derive(Default)]
struct FakeNode {
    /// How often it was asked for its height.
    asked: AtomicI64,
    is_down: AtomicBool,
}

impl FakeNode {
    fn answer(&self, body: &str) -> Result<String> {
        if body.contains("getblockcount") {
            self.asked.fetch_add(1, Ordering::Relaxed);
        }
        if self.is_down.load(Ordering::Relaxed) {
            bail!("timeout");
        }
        Ok(difficulty::tests::answer(body))
    }
}

/// The relay above: what it holds of one oracle, and what it was asked.
struct Relay {
    oracle: Key,
    prices: Mutex<BTreeMap<i64, SignedPrice>>,
    asked: Mutex<Vec<String>>,
    /// Answers no question about older prices.
    is_slow: Mutex<bool>,
}

impl Relay {
    fn publish(&self, sequences: &[i64]) {
        for &sequence in sequences {
            let price = sign_price(&self.oracle, SECONDS, sequence, 18_000 + sequence).signed;
            self.prices.lock().unwrap().insert(sequence, price);
        }
    }

    fn answer(&self, url: &str) -> Result<String> {
        let query = url.split('?').nth(1).unwrap();
        self.asked.lock().unwrap().push(query.to_string());
        let mut fields = query.split('&').filter_map(|field| field.split_once('='));
        let fields: BTreeMap<&str, &str> = fields.by_ref().collect();
        let number = |name: &str| fields.get(name).map(|text| text.parse::<i64>().unwrap());
        let first = number("minDataSequence");
        if first.is_some() && *self.is_slow.lock().unwrap() {
            bail!("timeout");
        }
        let range = first.unwrap_or(1)..=number("maxDataSequence").unwrap_or(i64::MAX);
        let prices = self.prices.lock().unwrap();
        let wanted = prices.range(range).rev();
        let is_known = fields["publicKey"] == self.oracle.public_key_hex();
        let messages: Vec<Value> = wanted
            .take(number("count").unwrap() as usize)
            .filter(|_| is_known)
            .map(|(_, signed)| as_json(fields["publicKey"], signed))
            .collect();
        Ok(json!({"oracleMessages": messages}).to_string())
    }

    fn questions(&self) -> Vec<String> {
        let key = format!("publicKey={}&", self.oracle.public_key_hex());
        let asked = std::mem::take(&mut *self.asked.lock().unwrap());
        asked.iter().map(|query| query.replace(&key, "")).collect()
    }
}

async fn try_world(settings: &[(&str, &str)], published: &[i64]) -> Result<World> {
    let relay = Arc::new(Relay {
        oracle: Key::from_secret(&[7; 32]).unwrap(),
        prices: Mutex::default(),
        asked: Mutex::default(),
        is_slow: Mutex::default(),
    });
    relay.publish(published);
    let (clock, dollars) = (Arc::new(AtomicI64::new(NOW)), Arc::new(AtomicI64::new(183)));
    let node = Arc::new(FakeNode::default());
    let (above, price, time) = (relay.clone(), dollars.clone(), clock.clone());
    let bchn = node.clone();
    let http = Http::Fake(Arc::new(move |url, body| {
        match price.load(Ordering::Relaxed) {
            _ if url.starts_with("relay/") => above.answer(url),
            _ if url == "node" => bchn.answer(body.unwrap()),
            0 => bail!("no answer"),
            dollars => feeds::tests::answer(url, body, dollars as f64),
        }
    }));
    let mut config = config(settings)?;
    config.mirrored = catalog_with(&[relay.oracle.public_key_hex()], 1_900_000_000)?;
    config.mirrored.truncate(1);
    config.data_dir = Path::new("x").into();
    let time: Clock = Arc::new(move || time.load(Ordering::Relaxed));
    let service = Service::new(config, Archive::in_memory(), http, time).await?;
    Ok(World {
        service: Arc::new(service),
        clock,
        dollars,
        relay,
        node,
    })
}

async fn world(settings: &[(&str, &str)], published: &[i64]) -> World {
    try_world(settings, published).await.unwrap()
}

/// A relay that reads another one which holds these prices.
async fn mirror(published: &[i64]) -> World {
    world(&[("UPSTREAM_ORACLE_RELAY_URL", "relay")], published).await
}

impl World {
    /// The answer to a request over a real connection.
    async fn get(&self, path: &str) -> Value {
        let address = serve(router(self.service.clone())).await;
        let url = format!("http://{address}/api/v1/{path}");
        serde_json::from_str(&Http::new().fetch(url, None).await.unwrap()).unwrap()
    }

    /// Sequences of the prices the service has of the oracle, newest first.
    fn kept(&self) -> Vec<i64> {
        let key = self.relay.oracle.public_key_hex();
        let prices = self.service.archive.prices(&key, PAGE, (1, i64::MAX));
        let sequence = |price: &SignedPrice| {
            let message = parse_price_message(&price.message_hex).unwrap();
            message.price_sequence
        };
        prices.unwrap().iter().map(sequence).collect()
    }
}

#[test]
fn without_a_key_it_is_a_relay() {
    let relay = config(&[]).unwrap();
    assert!(relay.own.is_none());
    assert_eq!((relay.port, relay.mirrored.len()), (7080, 9));
    assert_eq!(relay.upstream.as_deref(), Some(DEFAULT_RELAY_URL));
    let own = config(&OWN_ORACLE).unwrap().own.unwrap();
    assert_eq!(own.operator.ending_timestamp, 1_900_000_000);
    assert!(own.with_public_oracle && own.with_usdt && own.node.is_none());
    let relay_url = own.operator.relay_url.unwrap();
    assert_eq!(relay_url, "https://oracle.example.org");
    let kept_as_relay = [&OWN_ORACLE[..], &[("ORACLE_MODE", "relay")]].concat();
    assert!(config(&kept_as_relay).unwrap().own.is_none());
}

#[test]
fn a_setting_that_makes_no_sense_stops_the_start() {
    let key = OWN_ORACLE[0];
    for wrong in [
        &[("ORACLE_MODE", "sign")][..],
        &[("ORACLE_MODE", "signer")],
        &[key],
        &[("OPTN_ORACLE_PRIVATE_KEY_WIF", "L1"), OWN_ORACLE[1]],
        &[("ORACLE_PORT", "70800")],
    ] {
        assert!(config(wrong).is_err(), "{wrong:?}");
    }
}

#[tokio::test]
async fn prices_are_signed_in_sequence_and_anybody_can_check_them() {
    let world = world(&OWN_ORACLE, &[]).await;
    world.service.sign().await;
    // What the exchanges answer is always of the same moment, and good for a minute.
    world.clock.fetch_add(30_000, Ordering::Relaxed);
    world.dollars.store(185, Ordering::Relaxed);
    world.service.sign().await;

    let key = Key::from_wif(WIF).unwrap().public_key_hex();
    let answer = world
        .get(&format!("oracleMessages?publicKey={key}&count=5"))
        .await;
    let messages = answer["oracleMessages"].as_array().unwrap();
    let read = messages.iter().map(|message| {
        assert_eq!(message["publicKey"], key.as_str());
        let signed = SignedPrice {
            message_hex: message["message"].as_str().unwrap().into(),
            signature_hex: message["signature"].as_str().unwrap().into(),
        };
        assert!(signed.is_signed_by(&key));
        let read = parse_price_message(&signed.message_hex).unwrap();
        (
            read.price,
            read.price_sequence,
            read.message_sequence,
            read.timestamp,
        )
    });
    let expected = [(18_500, 2, 8, SECONDS + 30), (18_300, 1, 7, SECONDS)];
    assert_eq!(read.collect::<Vec<_>>(), expected);
    // Without a key it is about the own oracle, and two messages are enough to settle.
    assert_eq!(world.get("oracleMessages").await, answer);

    let about = world.get("oracleMetadata").await;
    assert_eq!(about["oracleMetadata"].as_array().unwrap().len(), 6);
    let newest = world.get("prices").await;
    assert_eq!(newest["signer"]["humanPrice"], 185.0);
    let health = world.get("health").await;
    assert_eq!(health["ok"], true);
    assert_eq!(health["mode"], "signer");
    assert_eq!(health["lastSignerTickMs"], NOW + 30_000);
    let usdt = health["lastBasket"]["usdtUsd"].as_f64().unwrap();
    assert!((usdt - 0.9988).abs() < 1e-9);
    assert_eq!(
        health["lastBasket"]["acceptedSources"]
            .as_array()
            .unwrap()
            .len(),
        8
    );
}

#[tokio::test]
async fn a_round_without_a_price_signs_nothing() {
    let world = world(&OWN_ORACLE, &[]).await;
    world.dollars.store(0, Ordering::Relaxed);
    world.service.sign().await;
    let health = world.get("health").await;
    let error = health["lastError"].as_str().unwrap();
    assert!(error.starts_with("0 sources"), "{error}");
    assert_eq!(health["lastSkippedReasons"].as_array().unwrap().len(), 11);
    assert_eq!(world.get("prices").await["signer"], Value::Null);

    world.dollars.store(183, Ordering::Relaxed);
    world.service.sign().await;
    let health = world.get("health").await;
    assert_eq!(health["lastError"], Value::Null);
    assert_eq!(world.get("prices").await["signer"]["priceSequence"], 1);
}

#[tokio::test]
async fn a_signer_that_has_stopped_says_so_and_stays_stopped() {
    let world = world(&OWN_ORACLE, &[]).await;
    world.service.sign().await;
    assert_eq!(world.get("health").await["ok"], true);
    let signer = world.service.signer.as_ref().unwrap();
    assert!(signer.check_not_behind(8).is_err());
    world.clock.fetch_add(30_000, Ordering::Relaxed);
    world.service.sign().await;
    let health = world.get("health").await;
    assert_eq!(health["ok"], false);
    let halted = health["signerHalted"].as_str().unwrap();
    assert!(halted.contains("a relay holds message 8"), "{halted}");
    assert_eq!(health["lastSignerTickMs"], NOW);
    assert_eq!(world.get("prices").await["signer"]["priceSequence"], 1);
}

#[tokio::test]
async fn the_public_oracle_and_the_work_in_the_blocks_are_asked_as_well() {
    let node = [
        ("BCHN_RPC_URL", "node"),
        ("UPSTREAM_ORACLE_RELAY_URL", "relay"),
        ("DIFFICULTY_REF_USD_PER_MWH", "1"),
    ];
    let world = world(&[&node[..], &OWN_ORACLE[..5]].concat(), &[]).await;
    world.service.sign().await;
    let health = world.get("health").await;
    // At one dollar for a megawatt hour, miners would spend far less than 183 dollars.
    let error = health["lastError"].as_str().unwrap();
    assert!(error.contains("the work in the blocks"), "{error}");
    assert_eq!(health["difficultyReference"]["height"], 1_000);
    let rejected = health["lastSkippedReasons"].as_array().unwrap();
    let expected = json!({"source": "public oracle", "reason": "no prices"});
    assert_eq!(rejected, &[expected]);
}

#[tokio::test]
async fn the_price_can_do_without_the_public_oracle() {
    let without = [
        ("ORACLE_BASKET_INCLUDE_PUBLIC_ORACLE", "false"),
        ("UPSTREAM_ORACLE_RELAY_URL", "relay"),
    ];
    let world = world(&[&without[..], &OWN_ORACLE[..5]].concat(), &[]).await;
    world.service.sign().await;
    let health = world.get("health").await;
    assert_eq!(health["lastBasket"]["rejected"], json!([]));
    assert!(world.relay.questions().is_empty());
}

#[tokio::test]
async fn the_node_is_asked_again_after_a_while() {
    let node = [
        ("BCHN_RPC_URL", "node"),
        ("DIFFICULTY_REF_REFRESH_MS", "10000"),
        ("DIFFICULTY_REF_USD_PER_MWH", "1"),
    ];
    let world = world(&[&node[..], &OWN_ORACLE].concat(), &[]).await;
    for (seconds, is_down, asked) in [(0, false, 1), (9, false, 1), (10, false, 2), (20, true, 3)] {
        world.clock.store(NOW + seconds * 1_000, Ordering::Relaxed);
        world.node.is_down.store(is_down, Ordering::Relaxed);
        world.service.sign().await;
        assert_eq!(world.node.asked.load(Ordering::Relaxed), asked);
        // What it said last still holds when it does not answer.
        let error = world.get("health").await["lastError"].to_string();
        assert!(error.contains("the work in the blocks"), "{error}");
    }
}

#[tokio::test]
async fn a_relay_that_knows_more_messages_of_the_key_keeps_it_from_starting() {
    let settings = [&OWN_ORACLE[..], &[("ORACLE_SEQUENCE_CHECK_URLS", "relay/")]].concat();
    // Nothing is known of the key 42, and a relay that says nothing is no reason to stop.
    assert!(try_world(&settings, &[1]).await.is_ok());

    let own = Key::from_wif(WIF).unwrap();
    let key = own.public_key_hex();
    let published = sign_price(&own, SECONDS, 7, 18_000).signed;
    let http = Http::Fake(Arc::new(move |_, _| {
        Ok(json!({"oracleMessages": [as_json(&key, &published)]}).to_string())
    }));
    let service = Service::new(
        config(&settings).unwrap(),
        Archive::in_memory(),
        http,
        Arc::new(|| NOW),
    );
    let refused = service.await.err().unwrap().to_string();
    assert!(refused.contains("a relay holds message 7"), "{refused}");
}

#[tokio::test]
async fn new_prices_take_one_question_and_missing_ones_a_second() {
    let world = mirror(&[1, 499, 500, 501, 1_000, 1_001, 1_295]).await;
    let last = [1_296, 1_297, 1_298, 1_299, 1_300];
    world.relay.publish(&last);
    let service = &world.service;
    service.mirror().await;
    let first_page = "count=500&minDataSequence=1&maxDataSequence=500";
    assert_eq!(world.relay.questions(), ["count=5", first_page]);
    let newest = [1_300, 1_299, 1_298, 1_297, 1_296];
    assert_eq!(world.kept(), [&newest[..], &[500, 499, 1]].concat());

    // A page that did not come is asked for again.
    *world.relay.is_slow.lock().unwrap() = true;
    world.clock.fetch_add(30_000, Ordering::Relaxed);
    service.mirror().await;
    let second_page = "count=500&minDataSequence=501&maxDataSequence=1000";
    assert_eq!(world.relay.questions(), ["count=5", second_page]);
    let health = world.get("health").await;
    assert_eq!(health["lastUpstreamError"], "timeout");
    assert_eq!(health["lastUpstreamSyncMs"], NOW);
    *world.relay.is_slow.lock().unwrap() = false;
    service.mirror().await;
    assert_eq!(world.relay.questions(), ["count=5", second_page]);
    service.mirror().await;
    let third_page = "count=500&minDataSequence=1001&maxDataSequence=1300";
    assert_eq!(world.relay.questions(), ["count=5", third_page]);
    let all = [&newest[..], &[1_295, 1_001, 1_000, 501, 500, 499, 1]].concat();
    assert_eq!(world.kept(), all);

    // From here on one question is enough, also after a gap in the numbers.
    world.relay.publish(&[1_301, 1_303]);
    service.mirror().await;
    service.mirror().await;
    assert_eq!(world.relay.questions(), ["count=5", "count=5"]);
    assert_eq!(world.kept()[..3], [1_303, 1_301, 1_300]);
    let health = world.get("health").await;
    assert_eq!(health["lastUpstreamError"], Value::Null);
    assert_eq!(health["lastUpstreamSyncMs"], NOW + 30_000);
    assert_eq!(
        (&health["mode"], &health["cachedOracles"]),
        (&json!("relay"), &json!(1))
    );
}

#[tokio::test]
async fn after_a_pause_only_what_was_missed_is_asked_for() {
    let world = mirror(&[1]).await;
    world.service.mirror().await;
    world.relay.publish(&[2, 3, 4, 5, 6]);
    world.service.mirror().await;
    world.relay.publish(&[7, 8, 9, 10, 11, 12]);
    world.service.mirror().await;
    let missed = "count=500&minDataSequence=7&maxDataSequence=12";
    let asked = ["count=5", "count=5", "count=5", missed];
    assert_eq!(world.relay.questions(), asked);
    assert_eq!(world.kept(), (1..=12).rev().collect::<Vec<_>>());
}

#[tokio::test]
async fn a_new_relay_begins_with_the_prices_it_would_keep() {
    let newest = MAX_HISTORY as i64 + 1_000;
    let world = mirror(&[newest]).await;
    world.service.mirror().await;
    let first_page = "count=500&minDataSequence=1001&maxDataSequence=1500";
    assert_eq!(world.relay.questions(), ["count=5", first_page]);
}

#[tokio::test]
async fn a_server_reads_it_like_any_other_relay() {
    let sequences: Vec<i64> = (1..=12).collect();
    let world = mirror(&sequences).await;
    world.service.mirror().await;
    world.service.mirror().await;
    let address = serve(router(world.service.clone())).await;
    let key = world.relay.oracle.public_key_hex();
    let server = Prices::new(
        Http::new(),
        Some(format!("http://{address}")),
        None,
        None,
        catalog_with(std::slice::from_ref(&key), 1_900_000_000).unwrap(),
        Arc::new(|| NOW),
    );
    let tick = server.latest_tick(&server.catalog[0]).await.unwrap();
    assert_eq!(tick.price_sequence, 12);
    assert!(tick.previous_message_hex.is_some());
    let prices: Vec<OraclePrice> = server.prices_from(&key, 3, 5).await;
    let read: Vec<i64> = prices.iter().map(|p| p.message.price_sequence).collect();
    assert_eq!(read, [3, 4, 5, 6, 7]);
}

#[tokio::test]
async fn it_has_the_limits_of_the_server_and_no_other_routes() {
    let world = world(&[("RATE_LIMIT_READ_PER_MIN", "2")], &[]).await;
    let address = serve(router(world.service.clone())).await;
    let http = Http::new();
    let get = |path: &str| http.fetch(format!("http://{address}{path}"), None);
    let wrong = get("/api/v1/orders").await.unwrap_err().to_string();
    assert!(wrong.contains("404"), "{wrong}");
    assert!(get("/api/v1/health").await.is_ok());
    let refused = get("/api/v1/health").await.unwrap_err().to_string();
    assert!(refused.contains("429"), "{refused}");
}
