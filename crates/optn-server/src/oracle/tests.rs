// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! The whole service: over HTTP for whoever reads it, and with other relays and
//! exchanges that are made up.

use super::*;
use crate::prices::{OraclePrice, Prices};
use crate::testing::{serve, serve_on, sign_price, TempDir};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use tokio::net::TcpListener;
use tokio::sync::watch;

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

/// A relay that reads the own oracle, next to one that never answers.
const CHECKED: (&str, &str) = ("ORACLE_SEQUENCE_CHECK_URLS", "nowhere,checker/");

/// A service whose clock and whose view of the world the test sets.
struct World {
    service: Arc<Service>,
    clock: Arc<AtomicI64>,
    /// By how many milliseconds that clock is ahead of the exchanges.
    is_ahead: Arc<AtomicI64>,
    /// What one BCH costs on every exchange; 0 when none of them answers.
    dollars: Arc<AtomicI64>,
    /// The relay above.
    relay: Arc<Relay>,
    /// The relay that has read what this service signed. At first it is down.
    checker: Arc<Relay>,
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

/// Another relay: what it holds of one oracle, and what it was asked.
struct Relay {
    oracle: Key,
    prices: Mutex<BTreeMap<i64, SignedPrice>>,
    asked: Mutex<Vec<String>>,
    /// Answers no question about older prices.
    is_slow: Mutex<bool>,
    is_down: AtomicBool,
}

impl Relay {
    fn of(oracle: Key) -> Arc<Relay> {
        Arc::new(Relay {
            oracle,
            prices: Mutex::default(),
            asked: Mutex::default(),
            is_slow: Mutex::default(),
            is_down: AtomicBool::default(),
        })
    }

    fn publish(&self, sequences: &[i64]) {
        for &sequence in sequences {
            let price = sign_price(&self.oracle, SECONDS, sequence, 18_000 + sequence).signed;
            self.prices.lock().unwrap().insert(sequence, price);
        }
    }

    fn answer(&self, url: &str) -> Result<String> {
        if self.is_down.load(Ordering::Relaxed) {
            bail!("timeout");
        }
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

    /// Gets a copy of the own prices in this archive, like a relay that reads them.
    fn read(&self, archive: &Archive) {
        let key = self.oracle.public_key_hex();
        for signed in archive.prices(&key, PAGE, (1, i64::MAX)).unwrap() {
            let message = parse_price_message(&signed.message_hex).unwrap();
            let mut prices = self.prices.lock().unwrap();
            prices.insert(message.price_sequence, signed);
        }
    }

    fn set_down(&self, is_down: bool) {
        self.is_down.store(is_down, Ordering::Relaxed);
    }

    fn questions(&self) -> Vec<String> {
        let key = format!("publicKey={}&", self.oracle.public_key_hex());
        let asked = std::mem::take(&mut *self.asked.lock().unwrap());
        asked.iter().map(|query| query.replace(&key, "")).collect()
    }
}

/// A service with these settings and this archive. The relay above it holds
/// `published`.
fn world_on(archive: Archive, settings: &[(&str, &str)], published: &[i64]) -> World {
    let relay = Relay::of(Key::from_secret(&[7; 32]).unwrap());
    relay.publish(published);
    let checker = Relay::of(Key::from_wif(WIF).unwrap());
    checker.set_down(true);
    let (clock, dollars) = (Arc::new(AtomicI64::new(NOW)), Arc::new(AtomicI64::new(183)));
    let (node, is_ahead) = (Arc::new(FakeNode::default()), Arc::new(AtomicI64::new(0)));
    let (above, reader, bchn) = (relay.clone(), checker.clone(), node.clone());
    let (price, time, ahead) = (dollars.clone(), clock.clone(), is_ahead.clone());
    let http = Http::Fake(Arc::new(move |url, body| {
        match price.load(Ordering::Relaxed) {
            _ if url.starts_with("relay/") => above.answer(url),
            _ if url.starts_with("checker/") => reader.answer(url),
            _ if url == "node" => bchn.answer(body.unwrap()),
            // A service on this machine that is not made up.
            _ if url.starts_with("http://127.0.0.1:") => {
                let runtime = tokio::runtime::Handle::current();
                runtime.block_on(Http::new().fetch(url.to_string(), None))
            }
            0 => bail!("no answer"),
            dollars => {
                let now_ms = time.load(Ordering::Relaxed) - ahead.load(Ordering::Relaxed);
                feeds::tests::answer(url, body, dollars as f64, now_ms)
            }
        }
    }));
    let mut config = config(settings).unwrap();
    if config.upstream.as_deref() == Some("relay") {
        config.mirrored = catalog_with(&[relay.oracle.public_key_hex()], 0).unwrap();
        config.mirrored.truncate(1);
    }
    config.data_dir = Path::new("x").into();
    let time = clock.clone();
    let time: Clock = Arc::new(move || time.load(Ordering::Relaxed));
    World {
        service: Arc::new(Service::new(config, archive, http, time).unwrap()),
        clock,
        is_ahead,
        dollars,
        relay,
        checker,
        node,
    }
}

fn world(settings: &[(&str, &str)], published: &[i64]) -> World {
    world_on(Archive::in_memory(), settings, published)
}

/// A relay that reads another one which holds these prices.
fn mirror(published: &[i64]) -> World {
    world(&[("UPSTREAM_ORACLE_RELAY_URL", "relay")], published)
}

impl World {
    /// The answer to a request over a real connection.
    async fn get(&self, path: &str) -> Value {
        let address = serve(router(self.service.clone())).await;
        let url = format!("http://{address}/api/v1/{path}");
        serde_json::from_str(&Http::new().fetch(url, None).await.unwrap()).unwrap()
    }

    /// One minute later, or a few of them.
    async fn sign_after(&self, minutes: i64) -> Value {
        self.clock.fetch_add(minutes * 60_000, Ordering::Relaxed);
        self.service.sign().await;
        self.get("health").await
    }

    /// The number of the last price that the service has signed itself.
    fn signed(&self) -> i64 {
        let key = self.checker.oracle.public_key_hex();
        self.service.archive.last_number(&key).unwrap()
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
    assert_eq!(
        (relay.port, relay.mirrored.len(), relay.kept),
        (7080, 9, 20_000)
    );
    assert_eq!(relay.upstream.as_deref(), Some(DEFAULT_RELAY_URL));
    let own = config(&OWN_ORACLE).unwrap().own.unwrap();
    assert_eq!(own.operator.ending_timestamp, 1_900_000_000);
    assert!(own.with_public_oracle && own.with_usdt && own.node.is_none());
    let relay_url = own.operator.relay_url.unwrap();
    assert_eq!(relay_url, "https://oracle.example.org");
    let kept_as_relay = [&OWN_ORACLE[..], &[("ORACLE_MODE", "relay")]].concat();
    assert!(config(&kept_as_relay).unwrap().own.is_none());
    let key = Key::from_wif(WIF).unwrap().public_key_hex();
    let of_another = config(&[("ORACLE_MIRROR_PUBLIC_KEYS", &key)]).unwrap();
    assert_eq!(of_another.mirrored.len(), 10);
    assert_eq!(of_another.mirrored[0].public_key, key);
}

#[test]
fn a_setting_that_makes_no_sense_stops_the_start() {
    let key = OWN_ORACLE[0];
    let own_key = Key::from_wif(WIF).unwrap().public_key_hex();
    let mirrors_itself = ("ORACLE_MIRROR_PUBLIC_KEYS", own_key.as_str());
    for wrong in [
        &[("ORACLE_MODE", "sign")][..],
        &[("ORACLE_MODE", "signer")],
        &[key],
        &[("OPTN_ORACLE_PRIVATE_KEY_WIF", "L1"), OWN_ORACLE[1]],
        &[("ORACLE_PORT", "70800")],
        &[("ORACLE_KEEP_PRICES", "499")],
        &[("ORACLE_MIRROR_PUBLIC_KEYS", "02ab")],
        &[key, OWN_ORACLE[1], mirrors_itself],
    ] {
        assert!(config(wrong).is_err(), "{wrong:?}");
    }
}

#[tokio::test]
async fn prices_are_signed_in_sequence_and_anybody_can_check_them() {
    let world = world(&OWN_ORACLE, &[]);
    world.service.sign().await;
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
    let world = world(&OWN_ORACLE, &[]);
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
    let world = world(&OWN_ORACLE, &[]);
    world.service.sign().await;
    assert_eq!(world.get("health").await["ok"], true);
    let signer = world.service.signer.as_ref().unwrap();
    let not_ours = sign_price(&world.checker.oracle, SECONDS, 2, 1);
    assert!(signer.check_is_ours(&not_ours).is_err());
    world.clock.fetch_add(30_000, Ordering::Relaxed);
    world.service.sign().await;
    let health = world.get("health").await;
    assert_eq!(health["ok"], false);
    let halted = health["signerHalted"].as_str().unwrap();
    assert!(halted.contains("a relay holds price 2"), "{halted}");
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
    let world = world(&[&node[..], &OWN_ORACLE[..5]].concat(), &[]);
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
    let world = world(&[&without[..], &OWN_ORACLE[..5]].concat(), &[]);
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
    let world = world(&[&node[..], &OWN_ORACLE].concat(), &[]);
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

/// Data in which the own oracle has signed one price, and the settings with
/// which it goes on.
async fn data_with_a_price() -> (TempDir, Vec<(&'static str, &'static str)>) {
    let dir = TempDir::new();
    let before = world_on(Archive::open(dir.path()).unwrap(), &OWN_ORACLE, &[]);
    before.service.sign().await;
    assert_eq!(before.signed(), 1);
    (dir, [&OWN_ORACLE[..], &[CHECKED]].concat())
}

#[tokio::test]
async fn old_data_signs_nothing() {
    let (dir, settings) = data_with_a_price().await;
    let world = world_on(Archive::open(dir.path()).unwrap(), &settings, &[]);
    // As long as no relay answers, nobody knows whether price 1 was the last one.
    for _ in 0..2 {
        let health = world.sign_after(1).await;
        let error = "no relay has confirmed yet what this key signed last";
        assert_eq!(health["lastError"], error);
        assert_eq!(health["lastCheckError"], "no answer; timeout");
    }
    // One that has nothing of this key does not know either.
    world.checker.set_down(false);
    let health = world.sign_after(1).await;
    let errors = "no answer; checker: no price of this key";
    assert_eq!(health["lastCheckError"], errors);
    assert_eq!(world.signed(), 1);

    world.checker.publish(&[1, 2, 3]);
    let health = world.sign_after(1).await;
    assert_eq!(health["ok"], false);
    let halted = health["signerHalted"].as_str().unwrap();
    assert!(halted.contains("holds price 3"), "{halted}");
    world.sign_after(1).await;
    assert_eq!(world.signed(), 1);
    let about = world.get("oracleMetadata").await;
    assert_eq!(about["oracleMetadata"].as_array().unwrap().len(), 6);
}

#[tokio::test]
async fn once_a_relay_has_confirmed_the_last_price_the_next_one_is_signed() {
    let (dir, settings) = data_with_a_price().await;
    let world = world_on(Archive::open(dir.path()).unwrap(), &settings, &[]);
    world.checker.read(&world.service.archive);
    world.checker.set_down(false);
    let health = world.sign_after(1).await;
    assert_eq!((world.signed(), &health["lastError"]), (2, &Value::Null));
    assert_eq!(health["lastCheckError"], "no answer");
    // From then on the relay may be away for a while.
    world.checker.set_down(true);
    let health = world.sign_after(1).await;
    assert_eq!(world.signed(), 3);
    assert_eq!(health["lastCheckError"], "no answer; timeout");
    // Somebody else signs with the same key.
    world.checker.publish(&[4]);
    world.checker.set_down(false);
    assert_eq!(world.sign_after(1).await["ok"], false);
    assert_eq!(world.signed(), 3);
}

#[tokio::test]
async fn a_new_key_starts_when_no_relay_knows_it() {
    let world = world(&[&OWN_ORACLE[..], &[CHECKED]].concat(), &[]);
    world.sign_after(1).await;
    let said = |about: Value| about["oracleMetadata"].as_array().unwrap().len();
    assert_eq!(world.signed(), 0);
    assert_eq!(said(world.get("oracleMetadata").await), 0);
    world.checker.set_down(false);
    world.sign_after(1).await;
    assert_eq!(world.signed(), 1);
    assert_eq!(said(world.get("oracleMetadata").await), 6);
    // The relay reads it a little later.
    world.sign_after(1).await;
    assert_eq!(world.signed(), 2);
}

/// The time of a message never goes back, so a wrong one would hold up the key.
#[tokio::test]
async fn a_wrong_clock_signs_nothing() {
    let world = world(&OWN_ORACLE, &[]);
    for wrong in [-3_600_000, 3_600_000] {
        world.is_ahead.store(wrong, Ordering::Relaxed);
        world.sign_after(1).await;
        assert_eq!(world.signed(), 0);
        let about = world.get("oracleMetadata").await;
        assert_eq!(about["oracleMetadata"], json!([]));
    }
    world.is_ahead.store(0, Ordering::Relaxed);
    world.sign_after(1).await;
    assert_eq!(world.signed(), 1);
}

/// The way README.md describes it: a second service reads the first one, and
/// the first one asks it before it signs.
#[tokio::test]
async fn a_second_relay_notices_when_the_first_one_starts_from_a_copy() {
    let listen = || TcpListener::bind("127.0.0.1:0");
    let (at_oracle, at_relay) = (listen().await.unwrap(), listen().await.unwrap());
    let url = |listener: &TcpListener| format!("http://{}", listener.local_addr().unwrap());
    let key = Key::from_wif(WIF).unwrap().public_key_hex();
    let (oracle_url, relay_url) = (url(&at_oracle), url(&at_relay));
    let settings = [
        &OWN_ORACLE[..],
        &[("ORACLE_SEQUENCE_CHECK_URLS", relay_url.as_str())],
    ]
    .concat();
    let relay = world(
        &[
            ("UPSTREAM_ORACLE_RELAY_URL", &oracle_url),
            ("ORACLE_MIRROR_PUBLIC_KEYS", &key),
        ],
        &[],
    );
    let (dir, copy) = (TempDir::new(), TempDir::new());
    let start = |dir: &TempDir| world_on(Archive::open(dir.path()).unwrap(), &settings, &[]);
    let oracle = start(&dir);
    serve_on(at_oracle, router(oracle.service.clone()));
    serve_on(at_relay, router(relay.service.clone()));

    oracle.sign_after(1).await;
    let file = |dir: &TempDir| dir.path().join("oracle.db");
    std::fs::copy(file(&dir), file(&copy)).unwrap();
    relay.service.mirror().await;
    assert_eq!(relay.signed(), 1);
    let again = start(&dir);
    again.sign_after(2).await;
    assert_eq!(again.signed(), 2);
    relay.service.mirror().await;
    assert_eq!(relay.signed(), 2);

    let copied = start(&copy);
    let health = copied.sign_after(3).await;
    let halted = health["signerHalted"].as_str().unwrap();
    assert!(halted.contains("holds price 2"), "{halted}");
    assert_eq!(copied.signed(), 1);
}

#[tokio::test]
async fn it_reads_and_signs_by_itself_until_it_is_stopped() {
    let settings = [("UPSTREAM_ORACLE_RELAY_URL", "relay")];
    let world = world(&[&settings[..], &OWN_ORACLE[..5]].concat(), &[1, 2]);
    let (stop, stopped) = watch::channel(false);
    let mut jobs = jobs(&world.service, &stopped);
    let work = async {
        while world.signed() == 0 || world.kept().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let limit = Duration::from_secs(10);
    tokio::time::timeout(limit, work).await.unwrap();
    stop.send(true).unwrap();
    while let Some(ended) = jobs.join_next().await {
        ended.unwrap();
    }
}

#[tokio::test]
async fn new_prices_take_one_question_and_missing_ones_a_second() {
    let world = mirror(&[1, 499, 500, 501, 1_000, 1_001, 1_295]);
    world.relay.publish(&[1_296, 1_297, 1_298, 1_299, 1_300]);
    let service = &world.service;
    service.mirror().await;
    // The newest ones first: running contracts need those.
    let first_page = "count=500&minDataSequence=796&maxDataSequence=1295";
    assert_eq!(world.relay.questions(), ["count=5", first_page]);
    let newest = [1_300, 1_299, 1_298, 1_297, 1_296, 1_295, 1_001, 1_000];
    assert_eq!(world.kept(), newest);
    assert_eq!(world.get("health").await["missingPrices"], 1_292);

    // A page that did not come is asked for again.
    *world.relay.is_slow.lock().unwrap() = true;
    world.clock.fetch_add(30_000, Ordering::Relaxed);
    service.mirror().await;
    let second_page = "count=500&minDataSequence=296&maxDataSequence=795";
    assert_eq!(world.relay.questions(), ["count=5", second_page]);
    let health = world.get("health").await;
    assert_eq!(health["lastUpstreamError"], "timeout");
    assert_eq!(health["lastUpstreamSyncMs"], NOW);
    *world.relay.is_slow.lock().unwrap() = false;
    service.mirror().await;
    assert_eq!(world.relay.questions(), ["count=5", second_page]);
    service.mirror().await;
    let third_page = "count=500&minDataSequence=1&maxDataSequence=295";
    assert_eq!(world.relay.questions(), ["count=5", third_page]);
    assert_eq!(world.kept(), [&newest[..], &[501, 500, 499, 1]].concat());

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
    let world = mirror(&[1]);
    world.service.mirror().await;
    world.relay.publish(&[2, 3, 4, 5, 6]);
    world.service.mirror().await;
    world.relay.publish(&[7, 8, 9, 10, 11, 12]);
    world.service.mirror().await;
    let missed = "count=500&minDataSequence=7&maxDataSequence=7";
    let asked = ["count=5", "count=5", "count=5", missed];
    assert_eq!(world.relay.questions(), asked);
    assert_eq!(world.kept(), (1..=12).rev().collect::<Vec<_>>());
}

/// The relay above can have had a pause of its own.
#[tokio::test]
async fn what_the_relay_above_did_not_have_is_asked_for_again_after_an_hour() {
    let world = mirror(&[1, 2, 5, 6, 7, 8, 9]);
    world.service.mirror().await;
    let gap = |from, to| format!("count=500&minDataSequence={from}&maxDataSequence={to}");
    assert_eq!(world.relay.questions(), ["count=5".to_string(), gap(1, 4)]);
    world.service.mirror().await;
    assert_eq!(world.get("health").await["missingPrices"], 2);
    world.relay.questions();

    world.relay.publish(&[3, 4]);
    world.clock.fetch_add(3_599_999, Ordering::Relaxed);
    world.service.mirror().await;
    assert_eq!(world.relay.questions(), ["count=5"]);
    world.clock.fetch_add(1, Ordering::Relaxed);
    world.service.mirror().await;
    assert_eq!(world.relay.questions(), ["count=5".to_string(), gap(3, 4)]);
    assert_eq!(world.get("health").await["missingPrices"], 0);
}

#[tokio::test]
async fn a_new_relay_begins_with_the_prices_it_would_keep() {
    let settings = [
        ("UPSTREAM_ORACLE_RELAY_URL", "relay"),
        ("ORACLE_KEEP_PRICES", "501"),
    ];
    let world = world(&settings, &[499, 500]);
    world.relay.publish(&[996, 997, 998, 999, 1_000]);
    world.service.mirror().await;
    world.service.mirror().await;
    let page = "count=500&minDataSequence=500&maxDataSequence=995";
    assert_eq!(world.relay.questions(), ["count=5", page, "count=5"]);
    assert_eq!(world.kept(), [1_000, 999, 998, 997, 996, 500]);
}

#[tokio::test]
async fn a_server_reads_it_like_any_other_relay() {
    let sequences: Vec<i64> = (1..=12).collect();
    let world = mirror(&sequences);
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
async fn a_question_that_it_does_not_understand_is_refused() {
    let sequences: Vec<i64> = (1..=501).collect();
    let world = mirror(&sequences);
    world.service.mirror().await;
    let key = world.relay.oracle.public_key_hex();
    let count = async |query: String| {
        let path = format!("oracleMessages?publicKey={key}{query}");
        let answer = world.get(&path).await;
        answer["oracleMessages"].as_array().unwrap().len()
    };
    assert_eq!(count("".into()).await, 2);
    // README.md names the limit.
    assert_eq!(count("&count=900".into()).await, 500);
    let from = |seconds: i64| format!("&minMessageTimestamp={}", SECONDS + seconds);
    let to = |seconds: i64| format!("&maxMessageTimestamp={}", SECONDS + seconds);
    assert_eq!(count(from(0)).await, 2);
    assert_eq!(count(from(1)).await, 0);
    assert_eq!(count(to(0)).await, 2);
    assert_eq!(count(to(-1)).await, 0);

    let address = serve(router(world.service.clone())).await;
    for wrong in [
        "oracleMessages?minMessageSequence=1",
        "oracleMessages?count=-1",
        "oracleMetadata?minDataSequence=1",
    ] {
        let url = format!("http://{address}/api/v1/{wrong}");
        let refused = Http::new().fetch(url, None).await.unwrap_err();
        assert!(refused.to_string().contains("400"), "{refused}");
    }
}

#[tokio::test]
async fn it_has_the_limits_of_the_server_and_no_other_routes() {
    let world = world(&[("RATE_LIMIT_READ_PER_MIN", "2")], &[]);
    let address = serve(router(world.service.clone())).await;
    let http = Http::new();
    let get = |path: &str| http.fetch(format!("http://{address}{path}"), None);
    let wrong = get("/api/v1/orders").await.unwrap_err().to_string();
    assert!(wrong.contains("404"), "{wrong}");
    assert!(get("/api/v1/health").await.is_ok());
    let refused = get("/api/v1/health").await.unwrap_err().to_string();
    assert!(refused.contains("429"), "{refused}");
}
