// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! `optn-server oracle`: a relay that passes on what the public price oracles
//! sign and, when it is given a key, an oracle of our own that signs BCH/USD.
//! It is a process of its own. Servers read it like any other relay.

mod archive;
mod basket;
mod difficulty;
mod feeds;
mod signer;

use crate::api::{answer_within_limits, no_such_route, Params, Reply};
use crate::app::{now_ms, Clock};
use crate::background::{Rounds, Stop, LIMITER_CLEANUP};
use crate::chain::all;
use crate::config::{Settings, DEFAULT_RELAY_URL};
use crate::http::{host, Http};
use crate::limits::{Limits, MaxConnections, RateLimiter, TrustProxy};
use crate::prices::{newest, read_relay, MAX_HISTORY};
use archive::Archive;
use axum::extract::{ConnectInfo, Request, State};
use axum::middleware::{from_fn_with_state, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use basket::{Answer, Basket, Group, NoPrice, Observation, Priced, Rejected, MAX_AGE_MS};
use difficulty::{Node, Reference};
use optn_core::crypto::Key;
use optn_core::oracle::{catalog_with, parse_price_message, Oracle, SignedPrice};
use optn_core::{bail, Error, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use signer::{terms, Operator, Signer};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::task::JoinSet;
use tower_http::cors::CorsLayer;

/// Prices asked for in every round, a few more than there can be new ones.
const NEWEST: usize = 5;
/// The most prices in one answer. README.md names it.
const PAGE: usize = 500;
/// The relay above may get prices that it lacks now, so it is asked for them again.
const LOOK_AGAIN_MS: i64 = 3_600_000;

struct Config {
    host: String,
    port: u16,
    data_dir: PathBuf,
    /// The relay above this one.
    upstream: Option<String>,
    poll: Duration,
    /// Whose prices are passed on.
    mirrored: Vec<Oracle>,
    /// How many prices of each of them.
    kept: i64,
    own: Option<OwnOracle>,
    trust_proxy: TrustProxy,
    limits: Limits,
}

/// An oracle of our own, and what its prices are made of.
struct OwnOracle {
    operator: Operator,
    /// The key has never signed anything.
    is_new_key: bool,
    /// Relays that read what it signs and know when the data here is old.
    check_urls: Vec<String>,
    chainlink_rpc_urls: Vec<String>,
    with_public_oracle: bool,
    with_usdt: bool,
    node: Option<Node>,
    usd_per_mwh: f64,
    reference_refresh_ms: i64,
}

impl Config {
    fn from_settings(setting: impl Fn(&str) -> Option<String>) -> Result<Config> {
        let settings = Settings(setting);
        let key = settings.text("OPTN_ORACLE_PRIVATE_KEY_WIF");
        let signs = match settings.text("ORACLE_MODE").map(|mode| mode.to_lowercase()) {
            None => key.is_some(),
            Some(mode) if mode == "signer" => true,
            Some(mode) if mode == "relay" => false,
            Some(mode) => bail!("ORACLE_MODE must be signer or relay, got \"{mode}\"."),
        };
        // The key of another service that signs, for one that checks it.
        let more_keys = settings.list("ORACLE_MIRROR_PUBLIC_KEYS", "");
        let config = Config {
            host: settings.text("ORACLE_HOST").unwrap_or("0.0.0.0".into()),
            port: settings.port("ORACLE_PORT", 7080)?,
            data_dir: settings
                .text("ORACLE_DATA_DIR")
                .unwrap_or("./data/oracle".into())
                .into(),
            upstream: match settings.url("UPSTREAM_ORACLE_RELAY_URL") {
                Some(url) if url.eq_ignore_ascii_case("off") => None,
                url => url.or(Some(DEFAULT_RELAY_URL.into())),
            },
            poll: settings.millis("ORACLE_POLL_MS", 30_000)?,
            mirrored: catalog_with(&more_keys, 0)?,
            kept: settings
                .number("ORACLE_KEEP_PRICES", PAGE as u32, MAX_HISTORY as u32)?
                .into(),
            own: match signs {
                true => Some(OwnOracle::from_settings(&settings, key)?),
                false => None,
            },
            trust_proxy: settings.trust_proxy()?,
            limits: settings.limits()?,
        };
        let own_key = config.own.as_ref().map(|o| o.operator.key.public_key_hex());
        if config
            .mirrored
            .iter()
            .any(|o| Some(&o.public_key) == own_key.as_ref())
        {
            bail!("ORACLE_MIRROR_PUBLIC_KEYS names the key that this service signs with.");
        }
        Ok(config)
    }
}

impl OwnOracle {
    fn from_settings<F: Fn(&str) -> Option<String>>(
        settings: &Settings<F>,
        key: Option<String>,
    ) -> Result<OwnOracle> {
        let Some(key) = key else {
            bail!("ORACLE_MODE=signer needs OPTN_ORACLE_PRIVATE_KEY_WIF.");
        };
        let ending_timestamp = settings.number("ORACLE_ENDING_TIMESTAMP", 0, 0)?;
        if ending_timestamp == 0 {
            bail!(
                "An oracle needs ORACLE_ENDING_TIMESTAMP: until when it promises to sign, in \
                 unix seconds."
            );
        }
        let text = |name: &str, default: &str| settings.text(name).unwrap_or(default.into());
        let is_on = |name: &str| settings.text(name).as_deref() != Some("false");
        Ok(OwnOracle {
            operator: Operator {
                key: Key::from_wif(&key)
                    .map_err(|error| Error::new(format!("OPTN_ORACLE_PRIVATE_KEY_WIF: {error}")))?,
                name: text("ORACLE_OPERATOR_NAME", "OPTN Labs"),
                website: text("ORACLE_OPERATOR_WEBSITE", "https://optnhedge.com"),
                relay_url: settings.url("ORACLE_PUBLIC_RELAY_URL"),
                ending_timestamp: ending_timestamp.into(),
            },
            is_new_key: settings.text("ORACLE_SIGNER_ALLOW_FRESH_START").as_deref() == Some("true"),
            check_urls: settings
                .list("ORACLE_SEQUENCE_CHECK_URLS", "")
                .iter()
                .map(|url| url.trim_end_matches('/').to_string())
                .collect(),
            chainlink_rpc_urls: settings.chainlink_rpc_urls(),
            with_public_oracle: is_on("ORACLE_BASKET_INCLUDE_PUBLIC_ORACLE"),
            with_usdt: is_on("ORACLE_BASKET_INCLUDE_STABLECOINS"),
            node: settings.url("BCHN_RPC_URL").map(|url| {
                let user = text("BCHN_RPC_USER", "");
                let login = format!("{user}:{}", text("BCHN_RPC_PASSWORD", ""));
                Node { url, login }
            }),
            usd_per_mwh: settings
                .number("DIFFICULTY_REF_USD_PER_MWH", 1, 100)?
                .into(),
            reference_refresh_ms: settings
                .number("DIFFICULTY_REF_REFRESH_MS", 1, 600_000)?
                .into(),
        })
    }
}

/// What the health route tells.
#[derive(Default)]
struct Status {
    read_upstream_at_ms: Option<i64>,
    upstream_error: Option<String>,
    signed_at_ms: Option<i64>,
    /// Why there was no price in the last round.
    error: Option<String>,
    /// A relay has confirmed since the start what the key signed last.
    is_compared: bool,
    /// Which relays could not do that in the last round.
    check_error: Option<String>,
    rejected: Vec<Rejected>,
    basket: Option<Basket>,
    /// With the time it was made.
    reference: Option<(Reference, i64)>,
}

/// How far the search for the prices of one oracle that are missing here has got.
#[derive(Clone, Copy)]
struct Search {
    /// It goes from the newest to the oldest, and what is above this is done.
    to: i64,
    /// At its end it rests until then.
    rests_until_ms: i64,
    /// How many there were in the last round of the search.
    missing: i64,
}

impl Search {
    const START: Search = Search {
        to: i64::MAX,
        rests_until_ms: 0,
        missing: 0,
    };
}

struct Service {
    config: Config,
    archive: Arc<Archive>,
    signer: Option<Signer>,
    http: Http,
    clock: Clock,
    limiter: RateLimiter,
    status: Mutex<Status>,
    /// By public key.
    searches: Mutex<HashMap<String, Search>>,
}

pub async fn run() -> Result<ExitCode> {
    let config = Config::from_settings(|name| std::env::var(name).ok())?;
    let address = format!("{}:{}", config.host, config.port);
    let archive = Archive::open(&config.data_dir)?;
    let service = Service::new(config, archive, Http::new(), Arc::new(now_ms))?;
    if let (Some(signer), Some(own)) = (&service.signer, &service.config.own) {
        println!("Prices are signed with the key {}.", signer.public_key());
        if own.check_urls.is_empty() {
            eprintln!(
                "ORACLE_SEQUENCE_CHECK_URLS names no relay: nobody will notice when this service \
                 starts from an old copy of its data."
            );
        }
    }
    let service = Arc::new(service);
    let jobs = |stop: &Stop| jobs(&service, stop);
    crate::run_until_stopped("oracle", &address, router(service.clone()), jobs).await
}

fn jobs(service: &Arc<Service>, stop: &Stop) -> JoinSet<()> {
    let mut jobs = JoinSet::new();
    let every = |period| (service.clone(), Rounds::every(period, stop));
    let (this, mut rounds) = every(service.config.poll);
    jobs.spawn(async move {
        while rounds.next().await {
            this.mirror().await;
        }
    });
    if service.signer.is_some() {
        let period = Duration::from_millis(terms().attestation_period_ms as u64);
        let (this, mut rounds) = every(period);
        jobs.spawn(async move {
            while rounds.next().await {
                this.sign().await;
            }
        });
    }
    let (this, mut rounds) = every(LIMITER_CLEANUP);
    jobs.spawn(async move {
        while rounds.next().await {
            this.limiter.forget_idle((this.clock)());
        }
    });
    jobs
}

impl Service {
    fn new(config: Config, archive: Archive, http: Http, clock: Clock) -> Result<Service> {
        let archive = Arc::new(archive);
        let signer = match &config.own {
            Some(own) => Some(Signer::open(
                archive.clone(),
                &config.data_dir,
                &own.operator,
                own.is_new_key,
            )?),
            None => None,
        };
        Ok(Service {
            limiter: RateLimiter::new(&config.limits, MaxConnections::default()),
            config,
            archive,
            signer,
            http,
            clock,
            status: Mutex::default(),
            searches: Mutex::default(),
        })
    }

    /// Reads what the oracles have signed since the last round.
    async fn mirror(&self) {
        let Some(relay) = &self.config.upstream else {
            return;
        };
        let oracles = self.config.mirrored.iter();
        let read = all(oracles.map(|oracle| self.mirror_one(relay, &oracle.public_key))).await;
        let count = read.len();
        let failed: Vec<String> = read
            .into_iter()
            .filter_map(|read| Some(read.err()?.to_string()))
            .collect();
        let mut status = self.status.lock().unwrap();
        if failed.len() < count {
            status.read_upstream_at_ms = Some((self.clock)());
        }
        status.upstream_error = (!failed.is_empty()).then(|| failed.join("; "));
    }

    /// Reads the newest prices of one oracle, and one page of those that are
    /// missing here: all of them at the first start, some after a pause.
    async fn mirror_one(&self, relay: &str, public_key: &str) -> Result<()> {
        let (kept, archive, now_ms) = (self.config.kept, &self.archive, (self.clock)());
        let known_to = archive.last_number(public_key)?;
        let prices = read_relay(&self.http, relay, public_key, NEWEST, None).await?;
        archive.add(public_key, &prices, kept)?;

        let known = self.searches.lock().unwrap().get(public_key).copied();
        let mut search = known.unwrap_or(Search::START);
        let numbers = prices.iter().map(|price| price.message.price_sequence);
        if numbers.min().is_some_and(|first| first > known_to + 1) {
            search = Search::START;
        } else if now_ms < search.rests_until_ms {
            return Ok(());
        }
        let last = archive.last_number(public_key)?;
        let oldest = (last - kept + 1).max(1);
        let mut read = Ok(());
        match archive.newest_gap(public_key, (oldest, last.min(search.to)))? {
            Some((first, last)) => {
                let page = (first.max(last - PAGE as i64 + 1), last);
                match read_relay(&self.http, relay, public_key, PAGE, Some(page)).await {
                    Ok(older) => {
                        archive.add(public_key, &older, kept)?;
                        search.to = page.0 - 1;
                    }
                    Err(error) => read = Err(error),
                }
            }
            None => {
                search = Search {
                    rests_until_ms: now_ms + LOOK_AGAIN_MS,
                    ..Search::START
                }
            }
        }
        search.missing = archive.count_missing(public_key, (oldest, last))?;
        let mut searches = self.searches.lock().unwrap();
        searches.insert(public_key.to_string(), search);
        read
    }

    /// Signs the next price, unless the sources do not support one.
    async fn sign(&self) {
        let (Some(own), Some(signer)) = (&self.config.own, &self.signer) else {
            return;
        };
        if signer.halted().is_some() {
            return;
        }
        let signed = self.sign_next(own, signer).await;
        let mut status = self.status.lock().unwrap();
        match signed {
            Ok(basket) => {
                status.basket = Some(basket);
                status.signed_at_ms = Some((self.clock)());
                status.error = None;
                status.rejected.clear();
            }
            Err(none) => {
                eprintln!("No price was signed: {}", none.reason);
                status.error = Some(none.reason);
                status.rejected = none.rejected;
            }
        }
    }

    /// Asks the relays that read what this key signs for its newest price. As
    /// long as none of them has shown one, the data here may be old, and the
    /// next numbers may be taken: then nothing is signed.
    async fn compare(&self, own: &OwnOracle, signer: &Signer) -> Result<()> {
        let key = signer.public_key();
        let relays = own.check_urls.iter();
        let asked = relays.map(|relay| read_relay(&self.http, relay, &key, 1, None));
        let mut is_compared = own.check_urls.is_empty();
        let mut problems = Vec::new();
        for (answer, relay) in all(asked).await.into_iter().zip(&own.check_urls) {
            match answer.as_deref().map(newest) {
                Ok(Some(price)) => {
                    signer.check_is_ours(price)?;
                    is_compared = true;
                }
                Ok(None) if !signer.has_signed_a_price() => is_compared = true,
                Ok(None) => problems.push(format!("{}: no price of this key", host(relay))),
                Err(error) => problems.push(error.to_string()),
            }
        }
        let mut status = self.status.lock().unwrap();
        status.is_compared |= is_compared;
        status.check_error = (!problems.is_empty()).then(|| problems.join("; "));
        if !status.is_compared {
            bail!("no relay has confirmed yet what this key signed last");
        }
        Ok(())
    }

    async fn sign_next(&self, own: &OwnOracle, signer: &Signer) -> Priced {
        self.compare(own, signer).await?;
        let reference = self.reference(own).await;
        let feeds = feeds::read(
            &self.http,
            &self.clock,
            own.with_usdt,
            &own.chainlink_rpc_urls,
        );
        let (mut inputs, public) = tokio::join!(feeds, self.public_price(own));
        match public {
            Some(Ok(price)) => inputs.observations.push(price),
            Some(Err(silent)) => inputs.silent.push(silent),
            None => {}
        }
        let now_ms = (self.clock)();
        let last_signed = signer.last_price()?;
        let basket = basket::price(inputs, now_ms, last_signed, reference.as_ref())?;
        // The exchanges have confirmed the clock. A time that is too late could
        // not be taken back.
        let now_seconds = now_ms.div_euclid(1_000);
        signer.publish_about(&own.operator, now_seconds)?;
        signer.sign(basket.price_usd, now_seconds)?;
        Ok(basket)
    }

    /// What the public oracle for dollars signed last.
    async fn public_price(&self, own: &OwnOracle) -> Option<Answer> {
        let relay = self.config.upstream.as_ref();
        let relay = relay.filter(|_| own.with_public_oracle)?;
        let source = "public oracle";
        let terms = terms();
        let read = read_relay(&self.http, relay, &terms.public_key, 1, None).await;
        let last = read.and_then(|prices| {
            let last = newest(&prices).map(|price| price.message);
            last.ok_or_else(|| Error::new("no prices"))
        });
        Some(match last {
            Ok(last) => Ok(Observation {
                source,
                group: Group::OracleNetwork,
                price: last.price as f64 / terms.attestation_scaling as f64,
                spread: 0.0,
                observed_at_ms: last.timestamp * 1_000,
                max_age_ms: MAX_AGE_MS,
            }),
            Err(error) => Err(Rejected {
                source,
                reason: error.to_string(),
            }),
        })
    }

    /// What the work in the blocks is worth, made anew from time to time. When
    /// the node does not answer, the last one stays: it only catches nonsense.
    async fn reference(&self, own: &OwnOracle) -> Option<Reference> {
        let node = own.node.as_ref()?;
        let now_ms = (self.clock)();
        let known = self.status.lock().unwrap().reference;
        if let Some((reference, made_at_ms)) = known {
            if now_ms - made_at_ms < own.reference_refresh_ms {
                return Some(reference);
            }
        }
        match Reference::read(&self.http, node, own.usd_per_mwh).await {
            Ok(reference) => {
                self.status.lock().unwrap().reference = Some((reference, now_ms));
                Some(reference)
            }
            Err(error) => {
                eprintln!("The price from the work in the blocks: {error}");
                known.map(|(reference, _)| reference)
            }
        }
    }
}

impl From<Error> for NoPrice {
    fn from(error: Error) -> NoPrice {
        NoPrice {
            reason: error.to_string(),
            rejected: Vec::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// The API

type Shared = State<Arc<Service>>;

fn router(service: Arc<Service>) -> Router {
    Router::new()
        .route("/api/v1/health", get(health))
        .route("/api/v1/oracles", get(oracles))
        .route("/api/v1/prices", get(newest_price))
        .route("/api/v1/oracleMessages", get(messages))
        .route("/api/v1/oracleMetadata", get(metadata))
        .fallback(no_such_route)
        .layer(from_fn_with_state(service.clone(), admit))
        .layer(CorsLayer::permissive())
        .with_state(service)
}

async fn admit(
    State(service): Shared,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
    next: Next,
) -> Response {
    let (trust, limiter) = (&service.config.trust_proxy, &service.limiter);
    answer_within_limits(trust, limiter, (service.clock)(), peer, request, next).await
}

fn ok(value: Value) -> Reply {
    Ok(Json(value).into_response())
}

fn as_json(public_key: &str, signed: &SignedPrice) -> Value {
    json!({
        "message": signed.message_hex,
        "publicKey": public_key,
        "signature": signed.signature_hex,
    })
}

impl Service {
    fn mode(&self) -> &'static str {
        match self.signer {
            Some(_) => "signer",
            None => "relay",
        }
    }

    fn own_key(&self) -> Option<String> {
        self.signer.as_ref().map(Signer::public_key)
    }

    /// Of how many other oracles there are prices here.
    fn mirrored(&self) -> Result<usize> {
        let oracles = self.config.mirrored.iter();
        let last: Result<Vec<i64>> = oracles
            .map(|oracle| self.archive.last_number(&oracle.public_key))
            .collect();
        Ok(last?.into_iter().filter(|&last| last > 0).count())
    }
}

async fn health(State(service): Shared) -> Reply {
    let halted = service.signer.as_ref().and_then(Signer::halted);
    let mirrored = service.mirrored()?;
    let searches = service.searches.lock().unwrap();
    let missing: i64 = searches.values().map(|search| search.missing).sum();
    let status = service.status.lock().unwrap();
    let own = service.config.own.as_ref();
    ok(json!({
        "ok": halted.is_none(),
        "service": "optn-hedge-oracle",
        "mode": service.mode(),
        "signerPublicKey": service.own_key(),
        "signerHalted": halted,
        "endingTimestamp": own.map(|own| own.operator.ending_timestamp),
        "upstreamRelayUrl": service.config.upstream,
        "cachedOracles": mirrored,
        "missingPrices": missing,
        "lastSignerTickMs": status.signed_at_ms,
        "lastUpstreamSyncMs": status.read_upstream_at_ms,
        "lastUpstreamError": status.upstream_error,
        "lastError": status.error,
        "lastCheckError": status.check_error,
        "lastBasket": status.basket,
        "lastSkippedReasons": status.rejected,
        "difficultyReference": status.reference.map(|(reference, _)| reference),
    }))
}

async fn oracles(State(service): Shared) -> Reply {
    let listed = |public_key: &str, source: &str, unit_code: &str| -> Result<Value> {
        let newest = service.archive.newest(public_key)?;
        Ok(json!({
            "publicKey": public_key,
            "source": source,
            "unitCode": unit_code,
            "latestMessage": newest.map(|signed| as_json(public_key, &signed)),
        }))
    };
    let own = service.own_key();
    let own = own.iter().map(|key| listed(key, "optn-signer", "USD"));
    let mirrored = service.config.mirrored.iter();
    let mirrored = mirrored.map(|o| listed(&o.public_key, "mirrored", &o.unit_code));
    let oracles: Result<Vec<Value>> = own.chain(mirrored).collect();
    ok(json!({
        "mode": service.mode(),
        "signerPublicKey": service.own_key(),
        "oracles": oracles?,
    }))
}

async fn newest_price(State(service): Shared) -> Reply {
    let newest = match service.own_key() {
        Some(key) => service.archive.newest(&key)?.map(|signed| (key, signed)),
        None => None,
    };
    let own = match newest {
        Some((key, signed)) => {
            let message = parse_price_message(&signed.message_hex)?;
            json!({
                "publicKey": key,
                "unitCode": "USD",
                "priceValue": message.price,
                "humanPrice": message.price as f64 / terms().attestation_scaling as f64,
                "messageTimestamp": message.timestamp,
                "messageSequence": message.message_sequence,
                "priceSequence": message.price_sequence,
            })
        }
        None => Value::Null,
    };
    ok(json!({"signer": own, "mirroredCount": service.mirrored()?}))
}

/// Another question would get a wrong answer without a word, so it is refused.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WantedPrices {
    /// Without one it is the own oracle.
    public_key: Option<String>,
    count: Option<usize>,
    min_data_sequence: Option<i64>,
    max_data_sequence: Option<i64>,
    min_message_timestamp: Option<i64>,
    max_message_timestamp: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WantedMetadata {
    public_key: Option<String>,
    count: Option<usize>,
}

impl Service {
    /// The key that is asked about: without one the own key.
    fn wanted_key(&self, wanted: Option<String>) -> Option<String> {
        let key = wanted.map(|key| key.trim().to_lowercase());
        key.filter(|key| !key.is_empty()).or_else(|| self.own_key())
    }
}

/// From the lowest to the highest; both are optional.
fn range(lowest: Option<i64>, highest: Option<i64>) -> (i64, i64) {
    (lowest.unwrap_or(1), highest.unwrap_or(i64::MAX))
}

/// Signed prices of one oracle, newest first.
async fn messages(State(service): Shared, Params(wanted): Params<WantedPrices>) -> Reply {
    let Some(key) = service.wanted_key(wanted.public_key) else {
        return ok(json!({"oracleMessages": []}));
    };
    let count = wanted.count.unwrap_or(2).clamp(1, PAGE);
    let numbers = range(wanted.min_data_sequence, wanted.max_data_sequence);
    let prices = match (wanted.min_message_timestamp, wanted.max_message_timestamp) {
        (None, None) => service.archive.prices(&key, count, numbers)?,
        (from, to) => {
            let times = range(from, to);
            service
                .archive
                .prices_between(&key, count, numbers, times)?
        }
    };
    let messages = prices.iter().map(|signed| as_json(&key, signed));
    ok(json!({"oracleMessages": messages.collect::<Vec<Value>>()}))
}

/// What the own oracle says about itself, newest first.
async fn metadata(State(service): Shared, Params(wanted): Params<WantedMetadata>) -> Reply {
    let own = service.own_key();
    let messages: Vec<Value> = match service.wanted_key(wanted.public_key) {
        Some(key) if own.as_ref() == Some(&key) => {
            let count = wanted.count.unwrap_or(20).clamp(1, PAGE);
            let metadata = service.archive.metadata(count)?;
            metadata
                .iter()
                .map(|signed| as_json(&key, signed))
                .collect()
        }
        _ => Vec::new(),
    };
    ok(json!({"oracleMetadata": messages}))
}

#[cfg(test)]
mod tests;
