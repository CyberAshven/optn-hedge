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
use crate::http::Http;
use crate::limits::{Limits, RateLimiter, TrustProxy};
use crate::prices::read_relay;
use archive::Archive;
use axum::extract::{ConnectInfo, Request, State};
use axum::middleware::{from_fn_with_state, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use basket::{Answer, Basket, Group, NoPrice, Observation, Priced, Rejected, MAX_AGE_MS};
use difficulty::{Node, Reference};
use optn_core::crypto::Key;
use optn_core::oracle::{parse_price_message, public_oracles, Oracle, SignedPrice};
use optn_core::{bail, Error, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use signer::{terms, Operator, Signer};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::task::JoinSet;
use tower_http::cors::CorsLayer;

/// Prices asked for in every round, a few more than there can be new ones.
const NEWEST: usize = 5;
/// The most prices in one answer, here and at the public relay.
const PAGE: usize = 500;

struct Config {
    host: String,
    port: u16,
    data_dir: PathBuf,
    /// The relay above this one.
    upstream: Option<String>,
    poll: Duration,
    /// Whose prices are passed on.
    mirrored: Vec<Oracle>,
    own: Option<OwnOracle>,
    trust_proxy: TrustProxy,
    limits: Limits,
}

/// An oracle of our own, and what its prices are made of.
struct OwnOracle {
    operator: Operator,
    /// The key has never signed anything.
    is_new_key: bool,
    /// Relays that may hold more of its messages than we do.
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
        Ok(Config {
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
            mirrored: public_oracles(),
            own: match signs {
                true => Some(OwnOracle::from_settings(&settings, key)?),
                false => None,
            },
            trust_proxy: settings.trust_proxy()?,
            limits: settings.limits()?,
        })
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
    rejected: Vec<Rejected>,
    basket: Option<Basket>,
    /// With the time it was made.
    reference: Option<(Reference, i64)>,
}

struct Service {
    config: Config,
    archive: Arc<Archive>,
    signer: Option<Signer>,
    http: Http,
    clock: Clock,
    limiter: RateLimiter,
    status: Mutex<Status>,
}

pub async fn run() -> Result<ExitCode> {
    let config = Config::from_settings(|name| std::env::var(name).ok())?;
    let address = format!("{}:{}", config.host, config.port);
    let archive = Archive::open(&config.data_dir)?;
    let service = Service::new(config, archive, Http::new(), Arc::new(now_ms)).await?;
    if let Some(signer) = &service.signer {
        println!("Prices are signed with the key {}.", signer.public_key());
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
    async fn new(config: Config, archive: Archive, http: Http, clock: Clock) -> Result<Service> {
        let archive = Arc::new(archive);
        let mut signer = None;
        if let Some(own) = &config.own {
            let (operator, data_dir) = (&own.operator, &config.data_dir);
            let started = Signer::open(archive.clone(), data_dir, operator, own.is_new_key)?;
            for relay in &own.check_urls {
                let key = started.public_key();
                match read_relay(&http, relay, &key, 1, None).await {
                    Ok(prices) => {
                        let published = prices.iter().map(|price| price.message.message_sequence);
                        started.check_not_behind(published.max().unwrap_or(0))?;
                    }
                    Err(error) => eprintln!("Not compared with a relay: {error}"),
                }
            }
            started.publish_about(operator, clock().div_euclid(1_000))?;
            signer = Some(started);
        }
        Ok(Service {
            limiter: RateLimiter::new(&config.limits, 0),
            config,
            archive,
            signer,
            http,
            clock,
            status: Mutex::default(),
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

    /// Reads the newest prices of one oracle. Older ones that are missing, after
    /// a pause for example, follow a page in every round.
    async fn mirror_one(&self, relay: &str, public_key: &str) -> Result<()> {
        let mut prices = read_relay(&self.http, relay, public_key, NEWEST, None).await?;
        let sequences = prices.iter().map(|price| price.message.price_sequence);
        let (Some(first), Some(last)) = (sequences.clone().min(), sequences.max()) else {
            return Ok(());
        };
        let oldest_kept = last - crate::prices::MAX_HISTORY as i64;
        let mut read_to = self.archive.read_to(public_key)?.max(oldest_kept);
        let mut read = Ok(());
        if first <= read_to + 1 {
            read_to = read_to.max(last);
        } else {
            let page = (read_to + 1, last.min(read_to + PAGE as i64));
            match read_relay(&self.http, relay, public_key, PAGE, Some(page)).await {
                Ok(older) => {
                    prices.extend(older);
                    read_to = page.1;
                }
                // The new prices are good all the same.
                Err(error) => read = Err(error),
            }
        }
        self.archive.add(public_key, &prices, read_to)?;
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

    async fn sign_next(&self, own: &OwnOracle, signer: &Signer) -> Priced {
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
        signer.sign(basket.price_usd, now_ms.div_euclid(1_000))?;
        Ok(basket)
    }

    /// What the public oracle for dollars signed last.
    async fn public_price(&self, own: &OwnOracle) -> Option<Answer> {
        let relay = self.config.upstream.as_ref();
        let relay = relay.filter(|_| own.with_public_oracle)?;
        let source = "public oracle";
        let terms = terms();
        let read = read_relay(&self.http, relay, &terms.public_key, 1, None).await;
        let newest = read.and_then(|prices| {
            let newest = prices.into_iter().max_by_key(|p| p.message.price_sequence);
            newest.ok_or_else(|| Error::new("no prices"))
        });
        Some(match newest {
            Ok(newest) => Ok(Observation {
                source,
                group: Group::OracleNetwork,
                price: newest.message.price as f64 / terms.attestation_scaling as f64,
                spread: 0.0,
                observed_at_ms: newest.message.timestamp * 1_000,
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
}

async fn health(State(service): Shared) -> Reply {
    let halted = service.signer.as_ref().and_then(Signer::halted);
    let mirrored = service.archive.mirrored()?;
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
        "lastSignerTickMs": status.signed_at_ms,
        "lastUpstreamSyncMs": status.read_upstream_at_ms,
        "lastUpstreamError": status.upstream_error,
        "lastError": status.error,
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
    ok(json!({"signer": own, "mirroredCount": service.archive.mirrored()?}))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Wanted {
    /// Without one it is the own oracle.
    public_key: Option<String>,
    count: Option<usize>,
    min_data_sequence: Option<i64>,
    max_data_sequence: Option<i64>,
}

impl Wanted {
    fn key(&self, service: &Service) -> Option<String> {
        let key = self
            .public_key
            .as_deref()
            .map(|key| key.trim().to_lowercase());
        key.filter(|key| !key.is_empty())
            .or_else(|| service.own_key())
    }

    fn count(&self, default: usize) -> usize {
        self.count.unwrap_or(default).clamp(1, PAGE)
    }
}

/// Signed prices of one oracle, newest first.
async fn messages(State(service): Shared, Params(wanted): Params<Wanted>) -> Reply {
    let range = (
        wanted.min_data_sequence.unwrap_or(1),
        wanted.max_data_sequence.unwrap_or(i64::MAX),
    );
    let messages: Vec<Value> = match wanted.key(&service) {
        Some(key) => {
            let prices = service.archive.prices(&key, wanted.count(2), range)?;
            prices.iter().map(|signed| as_json(&key, signed)).collect()
        }
        None => Vec::new(),
    };
    ok(json!({"oracleMessages": messages}))
}

/// What the own oracle says about itself, newest first.
async fn metadata(State(service): Shared, Params(wanted): Params<Wanted>) -> Reply {
    let own = service.own_key();
    let messages: Vec<Value> = match own.filter(|own| wanted.key(&service).as_ref() == Some(own)) {
        Some(key) => {
            let metadata = service.archive.metadata(wanted.count(20))?;
            metadata
                .iter()
                .map(|signed| as_json(&key, signed))
                .collect()
        }
        None => Vec::new(),
    };
    ok(json!({"oracleMetadata": messages}))
}

#[cfg(test)]
mod tests;
