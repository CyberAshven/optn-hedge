// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! The HTTP and WebSocket API. A route hands the request to the part of the
//! server that does the work and sends the result as JSON.

use crate::app::App;
use crate::auction::{required_funds, SubmitOrderRequest, MAX_LISTED_BATCHES, MAX_LISTED_ORDERS};
use crate::chain::{Utxo, TOO_MANY_COINS};
use crate::close::MutualCloseRequest;
use crate::funding::{FundingInputsRequest, FundingSignatureRequest};
use crate::limits::{classify, RateLimiter, TrustProxy};
use crate::offers::{SubmitOfferRequest, MAX_LISTED_OFFERS};
use crate::options::OptionsQuery;
use crate::orderbook::{CancelRequest, CreateOfferRequest, OfferFilter, TakeRequest};
use crate::public_json::to_public;
use crate::records::OrderStatus;
use crate::simulation::SimulationRequest;
use crate::spot::SpotQuery;
use axum::body::Bytes;
use axum::extract::ws::{close_code, CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{
    ConnectInfo, DefaultBodyLimit, FromRequest, FromRequestParts, Path, Query, Request, State,
};
use axum::http::header::{
    HeaderName, HeaderValue, REFERRER_POLICY, RETRY_AFTER, X_CONTENT_TYPE_OPTIONS, X_FRAME_OPTIONS,
};
use axum::http::request::Parts;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware::{from_fn, from_fn_with_state, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, delete, get, post};
use axum::{Extension, Json, Router};
use optn_core::offer_series::{OnchainOfferStatus, PrepareOfferRequest, TakeOfferRequest};
use optn_core::option::OptionTerms;
use optn_core::oracle::Oracle;
use optn_core::series::parse_series_id;
use optn_core::tx::{Assets, Transaction};
use optn_core::types::{Contract, ContractStatus, MutualCloseKind, PriceTick, Side};
use optn_core::{bail, Error, ANYHEDGE_DUST};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::cmp::Reverse;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::timeout;
use tower_http::cors::CorsLayer;
use tower_http::services::{ServeDir, ServeFile};

/// The largest request is a signed transaction in hex.
const MAX_BODY_BYTES: usize = 256 * 1024;
/// Addresses looked up in one request.
const MAX_ADDRESSES: usize = 60;
const DEFAULT_BATCHES: usize = 20;
/// Pages only listen on the WebSocket, so what they send stays tiny.
const MAX_FRAME_BYTES: usize = 4_096;
/// A page that takes longer than this to accept one message is gone.
const EVENT_TIMEOUT: Duration = Duration::from_secs(30);

const SECURITY_HEADERS: [(HeaderName, HeaderValue); 3] = [
    (X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")),
    (REFERRER_POLICY, HeaderValue::from_static("no-referrer")),
    (X_FRAME_OPTIONS, HeaderValue::from_static("DENY")),
];

type Server = State<Arc<App>>;
pub type Reply = Result<Response, Refusal>;

/// An answer that is not a result: `{"error": "..."}` with its status.
pub struct Refusal(StatusCode, String);

impl From<Error> for Refusal {
    fn from(error: Error) -> Refusal {
        Refusal(StatusCode::BAD_REQUEST, error.into())
    }
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        let Refusal(status, error) = self;
        (status, Json(json!({"error": error}))).into_response()
    }
}

fn send(status: StatusCode, value: Value) -> Reply {
    Ok((status, Json(to_public(value))).into_response())
}

fn ok(value: Value) -> Reply {
    send(StatusCode::OK, value)
}

/// The JSON body. No body counts as `{}`.
struct Body<T>(T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for Body<T> {
    type Rejection = Refusal;

    async fn from_request(request: Request, state: &S) -> Result<Body<T>, Refusal> {
        let bytes = Bytes::from_request(request, state)
            .await
            .map_err(|error| Refusal(error.status(), error.body_text()))?;
        let json: &[u8] = if bytes.is_empty() { b"{}" } else { &bytes };
        serde_json::from_slice(json).map(Body).map_err(|error| {
            let reason = format!("The request is not understood: {error}.");
            Refusal(StatusCode::BAD_REQUEST, reason)
        })
    }
}

/// What stands after the `?`.
pub struct Params<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequestParts<S> for Params<T> {
    type Rejection = Refusal;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Params<T>, Refusal> {
        let Query(params) = Query::from_request_parts(parts, state)
            .await
            .map_err(|error| Refusal(error.status(), error.body_text()))?;
        Ok(Params(params))
    }
}

pub fn router(app: Arc<App>) -> Router {
    let on_chain = Router::new()
        .route("/contracts/{address}/funding", post(register_funding))
        .route("/contracts/{address}/funding/inputs", post(funding_inputs))
        .route(
            "/contracts/{address}/funding/signature",
            post(funding_signature),
        )
        .route(
            "/contracts/{address}/mutual-close/preview",
            get(preview_close),
        )
        .route("/contracts/{address}/mutual-close", post(mutual_close))
        .route("/chain/utxos", post(utxos))
        .route("/chain/tip", get(tip))
        .route("/chain/transactions", post(send_transaction))
        .route("/market", get(market))
        .route("/series", get(series))
        .route("/series/{id}/required-funds", get(funds_required))
        .route("/orders", get(orders).post(submit_order))
        .route("/orders/{id}", get(order).delete(cancel_order))
        .route("/batches", get(batches))
        .route("/onchain-offers", get(offers).post(submit_offer))
        .route("/onchain-offers/prepare", post(prepare_offer))
        .route("/onchain-offers/{id}", get(offer))
        .route("/onchain-offers/{id}/take", post(prepare_take))
        .route("/onchain-offers/{id}/cancel", post(prepare_cancel))
        .route("/onchain-offers/{id}/submit", post(submit_spend))
        .route("/options", get(options).post(submit_options))
        .route("/options/{id}", get(option))
        .route("/options/fee", post(option_fee))
        .route("/options/submit", post(submit_option_spends))
        .route("/spot", get(spot_orders).post(submit_spot))
        .route("/spot/{id}", get(spot_order))
        .route("/spot/submit", post(submit_spot_spends))
        .route("/delphi/feed", get(delphi_feed))
        .route(
            "/delphi/contracts",
            get(delphi_contracts).post(open_delphi_contract),
        )
        .route("/delphi/contracts/{address}", get(delphi_contract))
        .route(
            "/delphi/contracts/{address}/fund",
            post(fund_delphi_contract),
        )
        .route(
            "/delphi/contracts/{address}/settle",
            post(settle_delphi_contract),
        )
        .route("/test-dollars", post(claim_test_dollars))
        .route("/test-coins", get(test_coins).post(ask_for_test_coins))
        .route("/test-coins/pay", post(give_test_coins))
        .route_layer(from_fn_with_state(app.clone(), needs_chain));
    let api = Router::new()
        .route("/health", get(health))
        .route("/oracles", get(oracles))
        .route("/fee-config", get(fee_config))
        .route("/simulate", post(simulate))
        .route("/offers", get(p2p_offers).post(create_p2p_offer))
        .route("/offers/{id}", delete(cancel_p2p_offer))
        .route("/offers/{id}/take", post(take_p2p_offer))
        .route("/contracts", get(contracts))
        .route("/contracts/{address}", get(contract))
        .route(
            "/contracts/{address}/check-settlement",
            post(check_settlement),
        )
        .route("/contracts/{address}/settle", post(settle))
        .merge(on_chain)
        .route_layer(from_fn(finish));

    let mut router = Router::new()
        .nest("/api/v1", api)
        .route("/api/{*path}", any(no_such_route))
        .route("/ws", get(events));
    if app.config.docs_archive_dir.is_dir() {
        let archive = ServeDir::new(&app.config.docs_archive_dir);
        router = router.nest_service("/docs/archive", archive);
    }
    if let Some(dir) = &app.config.web_dist_dir {
        // The page has its own routes; it finds out itself which one was asked for.
        let page = ServeFile::new(dir.join("index.html"));
        router = router.fallback_service(ServeDir::new(dir).fallback(page));
    }
    router
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(from_fn_with_state(app.clone(), admit))
        // Outermost, so that other sites can read every answer: anybody may
        // build a page for this order book.
        .layer(CorsLayer::permissive())
        .with_state(app)
}

async fn admit(
    State(app): Server,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
    next: Next,
) -> Response {
    let (trust, limiter) = (&app.config.trust_proxy, &app.limiter);
    answer_within_limits(trust, limiter, app.now_ms(), peer, request, next).await
}

#[derive(Clone, Copy)]
struct Client(IpAddr);

/// Every request passes here: it is counted against its sender's limit, and
/// the answer gets the security headers.
pub async fn answer_within_limits(
    trust: &TrustProxy,
    limiter: &RateLimiter,
    now_ms: i64,
    peer: SocketAddr,
    mut request: Request,
    next: Next,
) -> Response {
    let forwarded = request.headers().get_all("x-forwarded-for").iter();
    let forwarded: Vec<&str> = forwarded.filter_map(|value| value.to_str().ok()).collect();
    let client = trust.client(peer.ip(), &forwarded.join(","));
    request.extensions_mut().insert(Client(client));

    let class = classify(request.method().as_str(), request.uri().path());
    let admitted = class.map_or(Ok(()), |class| limiter.take(class, client, now_ms));
    let mut response = match admitted {
        Ok(()) => next.run(request).await,
        Err(seconds) => {
            let error = format!("Too many requests. Try again in {seconds} seconds.");
            let body = json!({"error": error, "retryAfterSeconds": seconds});
            let wait = [(RETRY_AFTER, seconds.to_string())];
            (StatusCode::TOO_MANY_REQUESTS, wait, Json(body)).into_response()
        }
    };
    response.headers_mut().extend(SECURITY_HEADERS);
    response
}

/// A request that changes something runs to its end, also when whoever sent it
/// hangs up. Otherwise a transaction could go out and never be recorded.
async fn finish(request: Request, next: Next) -> Response {
    if matches!(*request.method(), Method::GET | Method::HEAD) {
        return next.run(request).await;
    }
    let work = tokio::spawn(next.run(request));
    work.await
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn needs_chain(State(app): Server, request: Request, next: Next) -> Response {
    if app.chain.is_some() {
        return next.run(request).await;
    }
    let reason = "This needs chain access, which is switched off (ELECTRUM_SERVERS=none).";
    Refusal(StatusCode::SERVICE_UNAVAILABLE, reason.into()).into_response()
}

pub async fn no_such_route() -> Refusal {
    Refusal(StatusCode::NOT_FOUND, "There is no such API route.".into())
}

/// How many offers each order book has right now.
fn on_offer(app: &App) -> Value {
    let (orders, offers) = (app.store.orders(), app.store.offers());
    let open_orders = orders.iter().filter(|o| o.status == OrderStatus::Open);
    let open_offers = offers
        .iter()
        .filter(|o| app.has_onchain_offers() && o.offer.status == OnchainOfferStatus::Open);
    json!({
        "auction": open_orders.count(),
        "onchain": open_offers.count(),
        "direct": app.open_p2p_offers(&OfferFilter::default()).len(),
        "options": app.list_options(&OptionsQuery::default()).len(),
        "spot": app.list_spot(&SpotQuery::default()).len(),
    })
}

async fn health(State(app): Server) -> Reply {
    let has_chain = app.chain.is_some();
    let nodes = app.chain.as_ref().and_then(|chain| chain.nodes.as_ref());
    ok(json!({
        "ok": true,
        "service": "optn-hedge",
        "nowMs": app.now_ms(),
        "mode": "p2p-non-custodial",
        "lpLiability": false,
        "oraclesCached": app.prices.ticks().len(),
        "oracleStatus": app.prices.status(),
        "onOffer": on_offer(&app),
        "contractsTracked": app.store.contracts().len(),
        "network": app.config.network.as_str(),
        "chainVerification": has_chain,
        "chainServers": app.chain.as_ref().map(|chain| chain.servers()),
        "nodes": nodes.map(|nodes| nodes.seen()),
        "termsCopies": app.copies.as_ref().map(|copies| copies.report()),
        "delphiExperiment": app.delphi_experiment_summary(),
        "batchAuction": has_chain,
        "onchainOffers": app.has_onchain_offers(),
        "options": app.shows_options(),
        "spot": app.shows_spot(),
        "priceGuard": app.guard.status(app.prices.bch_usd(), app.now_ms()),
        "settlementAutoBroadcast": app.config.settlement_auto_broadcast,
    }))
}

#[derive(Deserialize)]
struct OraclesQuery {
    refresh: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ListedOracle<'a> {
    #[serde(flatten)]
    oracle: &'a Oracle,
    priority: usize,
    operator: &'static str,
    latest_tick: Option<PriceTick>,
    open_for_new_contracts: bool,
    latest_safe_maturity_timestamp: i64,
}

async fn oracles(State(app): Server, Params(query): Params<OraclesQuery>) -> Reply {
    if query.refresh.as_deref() == Some("1") && app.prices.ticks().is_empty() {
        app.prices.refresh_all().await;
    }
    let own_keys = &app.config.own_oracle_keys;
    let is_own = |oracle: &Oracle| {
        let mut keys = own_keys.iter();
        keys.any(|key| key.eq_ignore_ascii_case(&oracle.public_key))
    };
    let catalog = app.prices.catalog.iter().enumerate();
    let oracles: Vec<_> = catalog
        .map(|(priority, oracle)| ListedOracle {
            oracle,
            priority,
            operator: if is_own(oracle) {
                "OPTN Labs"
            } else {
                "external"
            },
            latest_tick: app.prices.tick(&oracle.public_key),
            open_for_new_contracts: oracle.is_open_for_new_contracts(app.now_seconds()),
            latest_safe_maturity_timestamp: oracle.latest_safe_maturity(),
        })
        .collect();
    ok(json!({"oracleStatus": app.prices.status(), "oracles": oracles}))
}

async fn fee_config(State(app): Server) -> Reply {
    let fees = &app.config.fees;
    ok(json!({
        "bps": fees.bps.to_string(),
        "feeMultiplier": fees.multiplier,
        "maxUsd": fees.max_usd,
        "maxSatoshis": fees.max_satoshis.to_string(),
        "dustLimitSatoshis": ANYHEDGE_DUST.to_string(),
        "feeEnabled": !fees.recipients.is_empty(),
    }))
}

async fn no_such_route_delphi() -> Refusal {
    Refusal(
        StatusCode::NOT_FOUND,
        "Experimental Delphi contracts are on chipnet only.".into(),
    )
}

async fn delphi_feed(State(app): Server) -> Reply {
    if !app.has_delphi_experiment() {
        return Err(no_such_route_delphi().await);
    }
    ok(app.delphi_feed_status().await?)
}

async fn delphi_contracts(State(app): Server) -> Reply {
    if !app.has_delphi_experiment() {
        return Err(no_such_route_delphi().await);
    }
    ok(json!({ "contracts": app.list_delphi_contracts()? }))
}

async fn delphi_contract(State(app): Server, Path(address): Path<String>) -> Reply {
    if !app.has_delphi_experiment() {
        return Err(no_such_route_delphi().await);
    }
    ok(json!({ "contract": app.delphi_contract(&address)? }))
}

async fn open_delphi_contract(
    State(app): Server,
    Body(terms): Body<optn_core::delphi_hedge::NewDelphiContract>,
) -> Reply {
    if !app.has_delphi_experiment() {
        return Err(no_such_route_delphi().await);
    }
    send(
        StatusCode::CREATED,
        json!({ "contract": app.open_delphi_contract(terms).await? }),
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DelphiFundRequest {
    tx_hex: String,
}

async fn fund_delphi_contract(
    State(app): Server,
    Path(address): Path<String>,
    Body(request): Body<DelphiFundRequest>,
) -> Reply {
    if !app.has_delphi_experiment() {
        return Err(no_such_route_delphi().await);
    }
    let contract = app.fund_delphi_contract(&address, &request.tx_hex).await?;
    ok(json!({ "contract": contract }))
}

async fn settle_delphi_contract(State(app): Server, Path(address): Path<String>) -> Reply {
    if !app.has_delphi_experiment() {
        return Err(no_such_route_delphi().await);
    }
    ok(json!({ "contract": app.settle_delphi_contract(&address).await? }))
}

async fn simulate(State(app): Server, Body(request): Body<SimulationRequest>) -> Reply {
    ok(json!(app.simulate(request).await?))
}

// -- offers with free terms --------------------------------------------------

async fn p2p_offers(State(app): Server, Params(filter): Params<OfferFilter>) -> Reply {
    ok(json!({"offers": app.open_p2p_offers(&filter)}))
}

async fn create_p2p_offer(State(app): Server, Body(request): Body<CreateOfferRequest>) -> Reply {
    let (offer, cancel_token) = app.create_p2p_offer(request)?;
    let created = json!({"offer": offer, "cancelToken": cancel_token});
    send(StatusCode::CREATED, created)
}

async fn cancel_p2p_offer(
    State(app): Server,
    Path(id): Path<String>,
    headers: HeaderMap,
    Body(body): Body<CancelRequest>,
) -> Reply {
    let header = |name| Some(headers.get(name)?.to_str().ok()?.to_string());
    let request = CancelRequest {
        cancel_token: header("x-cancel-token").or(body.cancel_token),
        signature: header("x-cancel-signature").or(body.signature),
    };
    app.cancel_p2p_offer(&id, &request)?;
    ok(json!({"ok": true, "offerId": id}))
}

async fn take_p2p_offer(
    State(app): Server,
    Path(id): Path<String>,
    Body(request): Body<TakeRequest>,
) -> Reply {
    let contract = app.take_p2p_offer(&id, request).await?;
    send(StatusCode::CREATED, json!({"contract": contract}))
}

// -- contracts ----------------------------------------------------------------

async fn contracts(State(app): Server) -> Reply {
    let mut contracts = app.store.contracts();
    contracts.sort_by_key(|contract| Reverse(contract.created_at));
    let contracts: Vec<_> = contracts.iter().map(|contract| listed(contract)).collect();
    ok(json!({"contracts": contracts}))
}

/// A contract in the list, which every page loads. How it was funded and closed
/// early is most of its size. Once it has ended, only its own address tells that.
fn listed(contract: &Contract) -> Value {
    match contract.status {
        ContractStatus::Settled | ContractStatus::Voided => json!(Contract {
            funding_session: None,
            mutual_close: None,
            ..contract.clone()
        }),
        _ => json!(contract),
    }
}

async fn contract(State(app): Server, Path(address): Path<String>) -> Reply {
    match app.store.contract(address.trim()) {
        Some(contract) => ok(json!({"contract": *contract})),
        None => Err(Refusal(StatusCode::NOT_FOUND, "Contract not found.".into())),
    }
}

async fn check_settlement(State(app): Server, Path(address): Path<String>) -> Reply {
    ok(json!({"contract": app.check_contract(&address).await?}))
}

async fn settle(State(app): Server, Path(address): Path<String>) -> Reply {
    let contract = app.settle(&address).await?;
    match &contract.settlement_error {
        // It is settled, or nodes have the payout.
        None => ok(json!({"contract": contract})),
        Some(error) => {
            let answer = json!({"error": error, "contract": contract});
            send(StatusCode::BAD_GATEWAY, answer)
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RegisterFunding {
    funding_tx_id: Option<String>,
}

async fn register_funding(
    State(app): Server,
    Path(address): Path<String>,
    Body(request): Body<RegisterFunding>,
) -> Reply {
    let txid = request.funding_tx_id.filter(|txid| !txid.trim().is_empty());
    let contract = app.verify_funding(&address, txid.as_deref()).await?;
    if app.is_contract_paid_for(&contract.contract_address) {
        return ok(json!({"contract": contract}));
    }
    let not_seen = "Funding transaction not found on-chain yet.";
    let error = contract.funding_issue.as_deref().unwrap_or(not_seen);
    let answer = json!({"error": error, "contract": contract});
    send(StatusCode::CONFLICT, answer)
}

async fn funding_inputs(
    State(app): Server,
    Path(address): Path<String>,
    Body(request): Body<FundingInputsRequest>,
) -> Reply {
    let contract = app.submit_funding_inputs(&address, request).await?;
    ok(json!({"contract": contract}))
}

async fn funding_signature(
    State(app): Server,
    Path(address): Path<String>,
    Body(request): Body<FundingSignatureRequest>,
) -> Reply {
    let contract = app.submit_funding_signature(&address, request).await?;
    ok(json!({"contract": contract}))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PreviewQuery {
    kind: Option<MutualCloseKind>,
    settlement_price: Option<i64>,
}

async fn preview_close(
    State(app): Server,
    Path(address): Path<String>,
    Params(query): Params<PreviewQuery>,
) -> Reply {
    let kind = query.kind.unwrap_or(MutualCloseKind::EarlyMaturation);
    let preview = app
        .preview_close(&address, kind, query.settlement_price)
        .await?;
    ok(json!({"preview": preview}))
}

async fn mutual_close(
    State(app): Server,
    Path(address): Path<String>,
    Body(request): Body<MutualCloseRequest>,
) -> Reply {
    ok(json!({"contract": app.submit_close(&address, request).await?}))
}

#[derive(Deserialize)]
struct UtxosRequest {
    #[serde(default)]
    addresses: Vec<String>,
    /// Coins with tokens on them too. Whoever spends one without looking loses the tokens.
    #[serde(default)]
    tokens: bool,
}

/// The height of the chain and its clock, which is what locktimes are compared with.
async fn tip(State(app): Server) -> Reply {
    let tip = app.chain()?.tip().await;
    let tip = tip.map_err(|error| Refusal(StatusCode::BAD_GATEWAY, error.into()))?;
    ok(json!({"height": tip.height, "medianTimePast": tip.median_time_past}))
}

/// Passes a signed transaction on to the network, whatever it does.
async fn send_transaction(State(app): Server, Body(request): Body<SubmitSpend>) -> Reply {
    let transaction = Transaction::decode_hex(request.signed_transaction_hex.trim())?;
    let txid = app.chain()?.broadcast(&transaction).await?;
    ok(json!({"txid": txid}))
}

/// Coins of a wallet that can pay for something here: those without a token, unless the caller asks for more.
async fn utxos(State(app): Server, Body(request): Body<UtxosRequest>) -> Reply {
    if !(1..=MAX_ADDRESSES).contains(&request.addresses.len()) {
        let reason = format!("addresses must list 1-{MAX_ADDRESSES} CashAddresses.");
        return Err(Error::new(reason).into());
    }
    let (mut addresses, mut scripts) = (Vec::new(), Vec::new());
    for address in &request.addresses {
        let script = app.locking_bytecode_of(address)?;
        if !scripts.contains(&script) {
            addresses.push(address);
            scripts.push(script);
        }
    }
    let wallet = app.chain()?.unspent(&scripts).await;
    let wallet = wallet.map_err(|error| match error == Error::new(TOO_MANY_COINS) {
        true => error.into(),
        false => Refusal(StatusCode::BAD_GATEWAY, error.into()),
    })?;
    let is_asked_for = |coin: &Utxo| coin.is_plain() || (request.tokens && coin.nft.is_none());
    let held = addresses.into_iter().zip(wallet);
    let held = held.flat_map(|(address, coins)| {
        let asked_for = coins.into_iter().filter(is_asked_for);
        asked_for.map(move |coin| (address, coin))
    });
    let in_use = app.coins_in_use();
    let listed = held.map(|(address, coin)| {
        let mut listed = json!({
            "address": address,
            "txid": coin.txid,
            "vout": coin.vout,
            "satoshis": coin.satoshis.to_string(),
            "height": coin.height,
            "inUse": in_use.contains(&coin.outpoint()),
        });
        if let Some(token) = coin.token {
            listed["token"] = json!(token);
        }
        listed
    });
    ok(json!({"utxos": listed.collect::<Vec<_>>()}))
}

// -- batch auction ------------------------------------------------------------

async fn market(State(app): Server) -> Reply {
    ok(json!(app.market()))
}

async fn series(State(app): Server) -> Reply {
    ok(json!({"series": app.series_list()}))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FundsQuery {
    side: Option<Side>,
    lots: i64,
    #[serde(default)]
    limit_premium_bps: i32,
}

async fn funds_required(
    State(app): Server,
    Path(id): Path<String>,
    Params(query): Params<FundsQuery>,
) -> Reply {
    let (satoshis, fee) = funds_required_for(&app, &id, &query)?;
    ok(json!({"satoshis": satoshis.to_string(), "feeSatoshis": fee.to_string()}))
}

/// The coins an order needs, and the fee of OPTN in the contract it can become.
fn funds_required_for(app: &App, id: &str, query: &FundsQuery) -> optn_core::Result<(i128, i128)> {
    let series = parse_series_id(id)?;
    let oracle = app.series_oracle(series.oracle())?;
    app.check_lots(query.lots, oracle)?;
    let Some(tick) = app.prices.tick(&oracle.public_key) else {
        bail!("No {} oracle price yet.", oracle.unit_code);
    };
    let required = required_funds(
        &series,
        oracle,
        query.side.unwrap_or(Side::Short),
        query.lots,
        query.limit_premium_bps.into(),
        tick.price_value,
    );
    let fee = app.expected_fee(&series, oracle, query.lots, tick.price_value);
    Ok((required, fee))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OrdersQuery {
    status: Option<OrderStatus>,
    series_id: Option<String>,
    limit: Option<usize>,
}

async fn orders(State(app): Server, Params(query): Params<OrdersQuery>) -> Reply {
    let orders = app.list_orders(
        query.series_id.as_deref(),
        query.status.unwrap_or(OrderStatus::Open),
        query.limit.unwrap_or(MAX_LISTED_ORDERS),
    );
    ok(json!({"orders": orders}))
}

async fn submit_order(State(app): Server, Body(request): Body<SubmitOrderRequest>) -> Reply {
    let order = app.submit_order(request).await?;
    send(StatusCode::CREATED, json!({"order": order}))
}

async fn order(State(app): Server, Path(id): Path<String>) -> Reply {
    match app.store.order(&id) {
        Some(order) => ok(json!({"order": *order})),
        None => Err(Refusal(StatusCode::NOT_FOUND, "Order not found.".into())),
    }
}

#[derive(Deserialize)]
struct CancelOrder {
    #[serde(default)]
    signature: String,
}

async fn cancel_order(
    State(app): Server,
    Path(id): Path<String>,
    Body(request): Body<CancelOrder>,
) -> Reply {
    let order = app.cancel_order(&id, &request.signature).await?;
    ok(json!({"order": order}))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BatchesQuery {
    series_id: Option<String>,
    /// Leaves out the rounds that only refused orders.
    #[serde(default)]
    traded: bool,
    limit: Option<usize>,
}

async fn batches(State(app): Server, Params(query): Params<BatchesQuery>) -> Reply {
    let limit = query.limit.unwrap_or(DEFAULT_BATCHES);
    let limit = limit.clamp(1, MAX_LISTED_BATCHES);
    let batches = app.store.latest_batches(limit, |batch| {
        let is_asked = |id: &String| batch.series_id == *id;
        query.series_id.as_ref().is_none_or(is_asked)
            && (!query.traded || batch.result.matched_lots > 0)
    });
    let batches: Vec<_> = batches.iter().map(|batch| json!(**batch)).collect();
    ok(json!({"batches": batches}))
}

// -- on-chain offers ----------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OffersQuery {
    status: Option<OnchainOfferStatus>,
    series_id: Option<String>,
    limit: Option<usize>,
}

async fn offers(State(app): Server, Params(query): Params<OffersQuery>) -> Reply {
    let offers = app.list_offers(
        query.series_id.as_deref(),
        query.status.unwrap_or(OnchainOfferStatus::Open),
        query.limit.unwrap_or(MAX_LISTED_OFFERS),
    );
    ok(json!({"offers": offers}))
}

async fn offer(State(app): Server, Path(id): Path<String>) -> Reply {
    match app.store.offer(&id) {
        Some(stored) => ok(json!({"offer": stored.offer})),
        None => Err(Refusal(StatusCode::NOT_FOUND, "Offer not found.".into())),
    }
}

async fn prepare_offer(State(app): Server, Body(request): Body<PrepareOfferRequest>) -> Reply {
    ok(json!({"prepared": app.prepare_offer(request).await?}))
}

async fn submit_offer(State(app): Server, Body(request): Body<SubmitOfferRequest>) -> Reply {
    let offer = app.submit_offer(request).await?;
    send(StatusCode::CREATED, json!({"offer": offer}))
}

async fn prepare_take(
    State(app): Server,
    Path(id): Path<String>,
    Body(request): Body<TakeOfferRequest>,
) -> Reply {
    ok(json!({"prepared": app.prepare_take(&id, request).await?}))
}

async fn prepare_cancel(State(app): Server, Path(id): Path<String>) -> Reply {
    ok(json!({"prepared": app.prepare_cancel(&id)?}))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SubmitSpend {
    signed_transaction_hex: String,
}

async fn submit_spend(
    State(app): Server,
    Path(id): Path<String>,
    Body(request): Body<SubmitSpend>,
) -> Reply {
    let signed = &request.signed_transaction_hex;
    ok(json!({"offer": app.submit_offer_spend(&id, signed).await?}))
}

// -- options ------------------------------------------------------------------

async fn options(State(app): Server, Params(query): Params<OptionsQuery>) -> Reply {
    let dollars = app.config.option_dollars.iter().map(|token| token.symbol);
    ok(json!({
        "options": app.list_options(&query),
        // What new ones may be in, the usual choice first. Nothing when there can be none.
        "dollars": dollars.collect::<Vec<_>>(),
        // Who starts the early auction of hedges made here.
        "watchPubkey": app.config.hedge_watch,
    }))
}

async fn option(State(app): Server, Path(id): Path<String>) -> Reply {
    match app.store.option(&id) {
        Some(stored) => ok(json!({"option": stored.option})),
        None => Err(Refusal(StatusCode::NOT_FOUND, "Option not found.".into())),
    }
}

async fn submit_options(State(app): Server, Body(request): Body<SubmitOfferRequest>) -> Reply {
    match app.submit_options(request).await {
        Ok(options) => send(StatusCode::CREATED, json!({"options": options})),
        Err(error) => Err(no_listing(&app, error).await),
    }
}

/// Why something is not listed. Some reasons pass by themselves, and those are no refusal.
async fn no_listing(app: &App, error: Error) -> Refusal {
    let Ok(chain) = app.chain() else {
        return error.into();
    };
    // Without the chain nobody knows whether it has the transaction.
    if chain.tip().await.is_err() {
        return Refusal(StatusCode::BAD_GATEWAY, error.into());
    }
    // And without a price nobody knows how much it is worth.
    if app.prices.bch_usd().is_none() {
        return Refusal(StatusCode::SERVICE_UNAVAILABLE, error.into());
    }
    error.into()
}

/// An option that somebody is about to offer.
#[derive(Deserialize)]
struct NewOption {
    terms: OptionTerms,
    collateral: Assets,
}

async fn option_fee(State(app): Server, Body(new): Body<NewOption>) -> Reply {
    ok(json!({"fee": app.option_fee(&new.terms, &new.collateral)?}))
}

async fn submit_option_spends(State(app): Server, Body(request): Body<SubmitSpend>) -> Reply {
    let options = app
        .submit_option_spends(&request.signed_transaction_hex)
        .await?;
    ok(json!({"options": options}))
}

// -- spot orders --------------------------------------------------------------

async fn spot_orders(State(app): Server, Params(query): Params<SpotQuery>) -> Reply {
    let dollars = app.config.spot_dollars.iter().map(|token| token.symbol);
    ok(json!({
        "orders": app.list_spot(&query),
        "trades": app.spot_trades(),
        // What new ones may be in, the usual choice first. Nothing when there can be none.
        "dollars": dollars.collect::<Vec<_>>(),
        "fee": app.spot_fee()?,
        "leastSatoshis": app.least_spot_fill()?.to_string(),
    }))
}

async fn spot_order(State(app): Server, Path(id): Path<String>) -> Reply {
    match app.store.spot_order(&id) {
        Some(stored) => ok(json!({"order": stored.order})),
        None => Err(Refusal(StatusCode::NOT_FOUND, "Order not found.".into())),
    }
}

async fn submit_spot(State(app): Server, Body(request): Body<SubmitOfferRequest>) -> Reply {
    match app.submit_spot(request).await {
        Ok(order) => send(StatusCode::CREATED, json!({"order": order})),
        Err(error) => Err(no_listing(&app, error).await),
    }
}

async fn submit_spot_spends(State(app): Server, Body(request): Body<SubmitSpend>) -> Reply {
    let orders = app
        .submit_spot_spends(&request.signed_transaction_hex)
        .await?;
    ok(json!({"orders": orders}))
}

async fn claim_test_dollars(State(app): Server, Body(request): Body<SubmitSpend>) -> Reply {
    let txid = app
        .claim_test_dollars(&request.signed_transaction_hex)
        .await?;
    ok(json!({"txid": txid}))
}

// -- coins of the test network ------------------------------------------------

async fn test_coins(State(app): Server) -> Reply {
    ok(json!({"waiting": app.waiting_for_test_coins()?}))
}

#[derive(Deserialize)]
struct AskForTestCoins {
    address: String,
}

async fn ask_for_test_coins(
    State(app): Server,
    Extension(Client(client)): Extension<Client>,
    Body(request): Body<AskForTestCoins>,
) -> Reply {
    ok(json!({"gift": app.ask_for_test_coins(&request.address, client)?}))
}

async fn give_test_coins(State(app): Server, Body(request): Body<SubmitSpend>) -> Reply {
    let txid = app.give_test_coins(&request.signed_transaction_hex).await?;
    ok(json!({"txid": txid}))
}

// -- events ---------------------------------------------------------------------

async fn events(
    State(app): Server,
    Extension(Client(client)): Extension<Client>,
    upgrade: WebSocketUpgrade,
) -> Response {
    upgrade
        .max_message_size(MAX_FRAME_BYTES)
        .max_frame_size(MAX_FRAME_BYTES)
        .on_upgrade(move |mut socket| async move {
            if app.limiter.open_connection(client) {
                follow(&app, &mut socket).await;
                app.limiter.close_connection(client);
            } else {
                let refusal = Message::Close(Some(CloseFrame {
                    code: close_code::POLICY,
                    reason: "Too many connections.".into(),
                }));
                let _ = timeout(EVENT_TIMEOUT, socket.send(refusal)).await;
            }
        })
}

/// Sends the current prices, then every event, until the page is gone or
/// cannot keep up. It connects again and loads what it missed.
async fn follow(app: &App, socket: &mut WebSocket) {
    let mut events = app.events.subscribe();
    let hello = json!({"type": "hello", "ticks": app.prices.ticks()});
    let mut next = Some(to_public(hello).to_string().into());
    loop {
        if let Some(event) = next.take() {
            let sent = timeout(EVENT_TIMEOUT, socket.send(Message::Text(event))).await;
            if !matches!(sent, Ok(Ok(()))) {
                return;
            }
        }
        tokio::select! {
            event = events.recv() => match event {
                Ok(event) => next = Some(event),
                Err(_) => return,
            },
            // What a page sends is ignored.
            received = socket.recv() => {
                if !matches!(received, Some(Ok(_))) {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "api_tests.rs"]
mod tests;
