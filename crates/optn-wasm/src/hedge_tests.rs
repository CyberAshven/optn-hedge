// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! What the page asks and what the wallet of the person then signs, checked
//! with the code the server checks it with. The page knows only the public
//! oracles, so the prices here are ones they signed.

use crate::answer;
use optn_core::address::{locking_bytecode_to_address, Network};
use optn_core::anyhedge::{create_contract, NewContract};
use optn_core::checks::{take_cost_limit, MAX_FEE_BPS};
use optn_core::crypto::Key;
use optn_core::direct::DirectTerms;
use optn_core::draft::{Holding, WalletCoin};
use optn_core::fees::FeeConfig;
use optn_core::funding::{check_signed_side, plan_funding};
use optn_core::mutual_close::plan_mutual_close;
use optn_core::offer::{
    build_fill, decode_announcement, legs_for_take, sign_coins, Coin, FillLeg, FillRequest, Party,
};
use optn_core::offer_series::{OnchainOffer, OnchainOfferStatus};
use optn_core::oracle::{parse_price_message, SignedPrice};
use optn_core::proof::{check_proof, decode_proof};
use optn_core::series::{funding_inputs_signing_digest, premium_satoshis, Side};
use optn_core::tx::{Assets, TokenAmount, Transaction, TxOutput};
use optn_core::types::{
    Contract, FundingInput, FundingSession, FundingSide, Mode, MutualCloseKind, SessionStatus,
};
use optn_match::types::Order;
use optn_match::{cancel_signing_digest, order_signing_digest};
use serde_json::{json, Value};

/// Two prices of the dollar oracle, a minute apart: $180.42 and $180.38.
const EARLIER: Signed = Signed(
    "02032c6bbb401e009e401e007a460000",
    "4bf3239655dfbbcd70e0392b9facbec75ecab1c0ec3db3731f822dcc5a8112d3\
     2e1f92f5d438c02346dc2c498ee746099896812f162845b5387815e88720877f",
);
const PRICE: Signed = Signed(
    "3e032c6bbc401e009f401e0076460000",
    "aea7c4bb8065b2724192d1fb3c9935333462a90e046a142e038787076dc0e785\
     32117989c0dac28cc64d27bda70243c031df570130cf4034c33af1b893698295",
);
/// A price of the euro oracle.
const EURO: Signed = Signed(
    "41032c6be9251c00d0251c0013420000",
    "00b8873914e0e62d59f89753ea9861968d421443eb20788b5f5c38e8db65e856\
     004427870e43192219ca2002c57b911ceb1cda072e5ff4a255da1852fc4dc1a6",
);
const PRICE_TIME: i64 = 1_798_046_526;
const NOW: i64 = PRICE_TIME + 30;
const OLD: i64 = PRICE_TIME + 601;
const DOLLAR_ORACLE: &str = "02d09db08af1ff4e8453919cc866a4be427d7bfe18f2c05e5444c196fcf6fd2818";
const SERIES: &str = "USD-LONG_4X-7D";
/// Keys of the wallet, of somebody else, and of a fee address.
const WALLET: u8 = 2;
const WALLET_2: u8 = 3;
const OTHER: u8 = 4;
const FEE: u8 = 5;

#[derive(Clone, Copy)]
struct Signed(&'static str, &'static str);

impl Signed {
    fn price(self) -> SignedPrice {
        SignedPrice {
            message_hex: self.0.into(),
            signature_hex: self.1.into(),
        }
    }

    /// As the server sends it to the page.
    fn tick(self) -> Value {
        let price = parse_price_message(self.0).unwrap().price;
        json!({ "rawMessageHex": self.0, "signatureHex": self.1, "priceValue": price })
    }
}

fn ask(method: &str, mut request: Value) -> Result<Value, String> {
    request["method"] = json!(method);
    let mut answer = answer(request.to_string().as_bytes());
    match answer["error"].take() {
        Value::Null => Ok(answer["ok"].take()),
        error => Err(error.as_str().unwrap().into()),
    }
}

fn ok(method: &str, request: Value) -> Value {
    ask(method, request).unwrap()
}

/// `request` with one thing changed is refused, and the reason contains `why`.
fn refused(method: &str, request: &Value, change: impl FnOnce(&mut Value), why: &str) {
    let mut request = request.clone();
    change(&mut request);
    let reason = match ask(method, request) {
        Ok(_) => panic!("{method} has to say: {why}"),
        Err(reason) => reason,
    };
    assert!(reason.contains(why), "{method}: {reason}, not: {why}");
}

fn key(byte: u8) -> Key {
    Key::from_secret(&[byte; 32]).unwrap()
}

fn address(owner: u8) -> String {
    locking_bytecode_to_address("bchtest", &key(owner).p2pkh_locking_bytecode()).unwrap()
}

fn coin(owner: u8, id: u8, satoshis: i64) -> WalletCoin {
    WalletCoin {
        public_key: key(owner).public_key_hex(),
        coin: Holding {
            txid: hex::encode([id; 32]),
            vout: 0,
            assets: Assets {
                satoshis,
                token: None,
            },
        },
    }
}

fn locked(coins: &[WalletCoin]) -> Vec<Coin> {
    coins.iter().map(|coin| coin.locked().unwrap()).collect()
}

fn outpoints(coins: &[WalletCoin]) -> Vec<String> {
    coins.iter().map(|coin| coin.coin.outpoint()).collect()
}

fn sources(coins: &[WalletCoin]) -> Vec<TxOutput> {
    let source = |coin: Coin| TxOutput::new(coin.satoshis, coin.locking_bytecode).unwrap();
    locked(coins).into_iter().map(source).collect()
}

fn request_of(answer: &Value) -> Value {
    serde_json::from_str(answer["request"].as_str().unwrap()).unwrap()
}

fn transaction_of(answer: &Value) -> Transaction {
    Transaction::decode_hex(request_of(answer)["transaction"].as_str().unwrap()).unwrap()
}

/// What the wallet answers: the transaction with a signature on each of its
/// `coins`, which have to be the ones the page is told to have signed.
fn signed(answer: &Value, coins: &[WalletCoin]) -> Transaction {
    let mut transaction = transaction_of(answer);
    let own = |outpoint: &String| {
        let mut coins = coins.iter();
        coins.find(|coin| coin.coin.outpoint() == *outpoint)
    };
    let inputs = transaction.inputs.iter().enumerate();
    let signers: Vec<_> = inputs
        .filter_map(|(index, input)| Some((index, &own(&input.outpoint())?.public_key)))
        .collect();
    assert_eq!(answer["signers"], json!(signers));
    assert_eq!(signers.len(), coins.len());
    for owner in [WALLET, WALLET_2].map(key) {
        let is_own = |coin: &&WalletCoin| coin.public_key == owner.public_key_hex();
        let own: Vec<_> = coins.iter().filter(is_own).cloned().collect();
        sign_coins(&mut transaction, &locked(&own), &owner).unwrap();
    }
    transaction
}

#[test]
fn coins_are_chosen_the_largest_first() {
    let mut wallet = vec![
        coin(WALLET, 1, 300),
        coin(WALLET_2, 2, 500),
        coin(WALLET, 3, 200),
        coin(WALLET, 4, 9_000),
    ];
    // Coins with tokens stay where they are.
    wallet[3].coin.assets.token = Some(TokenAmount {
        category: "05".repeat(32),
        amount: 1,
    });
    let choose = |wallet: &[WalletCoin], satoshis: i64| {
        let request = json!({ "wallet": wallet, "satoshis": satoshis.to_string() });
        let chosen: Vec<WalletCoin> = serde_json::from_value(ask("chooseCoins", request)?).unwrap();
        Ok::<_, String>(outpoints(&chosen))
    };
    let expected = outpoints(&[wallet[1].clone(), wallet[0].clone(), wallet[2].clone()]);
    for (satoshis, count) in [(0, 1), (500, 1), (501, 2), (800, 2), (801, 3), (1_000, 3)] {
        assert_eq!(choose(&wallet, satoshis).unwrap(), expected[..count]);
    }
    let missing = choose(&wallet, 1_001).unwrap_err();
    assert!(missing.contains("holds 1000 sats in usable coins; 1001 sats"));
    assert!(choose(&wallet[3..], 0).is_err());

    // A contract names a key. Then a coin of that key comes first.
    let of_key = |owner: u8, satoshis: i64| {
        let public_key = key(owner).public_key_hex();
        let request = json!({
            "wallet": wallet,
            "satoshis": satoshis.to_string(),
            "publicKey": public_key,
        });
        let chosen: Vec<WalletCoin> = serde_json::from_value(ask("chooseCoins", request)?).unwrap();
        Ok::<_, String>(outpoints(&chosen))
    };
    let [largest, second, third] = expected.as_slice() else {
        panic!("{expected:?}");
    };
    let of_first = [second.clone(), largest.clone(), third.clone()];
    for (satoshis, count) in [(300, 1), (301, 2), (801, 3)] {
        assert_eq!(of_key(WALLET, satoshis).unwrap(), of_first[..count]);
    }
    assert_eq!(of_key(WALLET_2, 1_000).unwrap(), expected);
    let nothing = of_key(OTHER, 1).unwrap_err();
    assert!(nothing.contains("no coin at the address"), "{nothing}");

    // The server takes twenty coins for one order.
    let many: Vec<_> = (0..21).map(|id| coin(WALLET, id, 10)).collect();
    assert_eq!(choose(&many, 200).unwrap().len(), 20);
    assert!(choose(&many, 201).unwrap_err().contains("holds 200 sats"));
}

fn form(side: Side) -> Value {
    json!({
        "seriesId": SERIES,
        "side": side,
        "lots": 10,
        "minFillLots": 2,
        "limitPremiumBps": 25,
        "priceRangeBps": 300,
        "validForSeconds": 3_600,
    })
}

/// An offer as the server lists it, posted at the earlier price.
fn offer_of(owner: u8, side: Side) -> OnchainOffer {
    let wallet = [coin(owner, 7, 900_000_000)];
    let now = PRICE_TIME - 60;
    let form = form(side);
    let request = json!({ "form": form, "tick": EARLIER.tick(), "wallet": wallet, "now": now });
    let posted = transaction_of(&ok("postOffer", request));
    OnchainOffer {
        id: format!("{}:0", hex::encode([7; 32])),
        series_id: SERIES.into(),
        terms: decode_announcement(&posted.outputs[1].locking_field).unwrap(),
        original_lots: 10,
        status: OnchainOfferStatus::Open,
        txid: hex::encode([7; 32]),
        vout: 0,
        satoshis: posted.outputs[0].value as i64,
        address: String::new(),
        seq: 1,
        created_at_ms: 0,
        fills: Vec::new(),
        closed_txid: None,
    }
}

#[test]
fn an_offer_is_posted_around_the_price_the_oracle_signed() {
    let limits = ok("offerLimits", json!({ "seriesId": SERIES }));
    let windows = json!({ "short": 7 * 86_400 / 2, "long": 86_400 });
    assert_eq!(
        limits,
        json!({ "highLiquidationBps": 100_000, "maxWindowSeconds": windows })
    );

    let wallet = [
        coin(WALLET, 1, 10_000),
        coin(WALLET_2, 2, 900_000_000),
        coin(WALLET, 3, 20_000),
    ];
    let form = form(Side::Short);
    let request = json!({ "form": form, "tick": PRICE.tick(), "wallet": wallet, "now": NOW });
    let answer = ok("postOffer", request.clone());
    let posted = signed(&answer, &wallet[1..2]);
    posted
        .verify_p2pkh_input(0, &sources(&wallet[1..2]))
        .unwrap();
    let terms = decode_announcement(&posted.outputs[1].locking_field).unwrap();
    assert_eq!(terms.owner_pubkey, key(WALLET_2).public_key_hex());
    // 3% around $180.38, rounded to the inside.
    assert_eq!(
        (terms.min_start_price, terms.max_start_price),
        (17_497, 18_579)
    );
    assert_eq!((terms.valid_from, terms.valid_until), (NOW, NOW + 3_600));
    let offer = &posted.outputs[0];
    assert_eq!(offer.locking_field, terms.locking_bytecode().unwrap());
    let funds = json!({ "form": form, "price": 18_038, "now": NOW });
    assert_eq!(ok("offerFunds", funds), json!(offer.value.to_string()));
    let change = &posted.outputs[2];
    assert_eq!(change.locking_field, key(WALLET_2).p2pkh_locking_bytecode());
    let fee: i64 = answer["minerFee"].as_str().unwrap().parse().unwrap();
    assert_eq!(offer.value + change.value + fee as u64, 900_000_000);
    assert!((300..1_000).contains(&fee));

    // A clock that is behind does not date the offer before its price.
    let mut behind = request.clone();
    behind["now"] = json!(PRICE_TIME - 600);
    let posted = transaction_of(&ok("postOffer", behind));
    let terms = decode_announcement(&posted.outputs[1].locking_field).unwrap();
    assert_eq!(terms.valid_from, PRICE_TIME);

    let refused = |change: fn(&mut Value), why| refused("postOffer", &request, change, why);
    refused(|ask| ask["now"] = json!(OLD), "signed 601 seconds ago");
    refused(|ask| ask["now"] = json!(PRICE_TIME - 601), "from now");
    refused(|ask| ask["tick"] = EURO.tick(), "not signed by the oracle");
    refused(
        |ask| ask["tick"]["priceValue"] = json!(18_039),
        "different price than the oracle signed",
    );
    refused(
        |ask| ask["form"]["validForSeconds"] = json!(302_401),
        "from 600 to 302400",
    );
    refused(
        |ask| ask["form"]["seriesId"] = json!("JPY-LONG_4X-7D"),
        "No oracle for JPY",
    );
    refused(|ask| ask["wallet"] = json!([]), "Add funds");
}

#[test]
fn a_take_is_signed_only_when_it_is_the_one_on_screen() {
    // Whoever is short pays the fee.
    let offer = offer_of(OTHER, Side::Long);
    let coins = [coin(WALLET, 8, 60_000_000), coin(WALLET_2, 9, 40_000_000)];
    // What the server does. The change goes to the address the page named.
    let prepare = |start: Signed, lots: i64, fee: i64| {
        let offer_coin = offer.coin();
        let taker = FillLeg::Coins {
            party: Party::from_public_key(&coins[0].public_key).unwrap(),
            coins: &locked(&coins),
            change_locking_bytecode: key(WALLET).p2pkh_locking_bytecode(),
        };
        let (short, long) = legs_for_take(&offer.terms, &offer_coin, taker);
        let plan = build_fill(FillRequest {
            shape: &offer.terms.shape,
            short,
            long,
            start: &start.price(),
            lots,
            premium_bps: offer.terms.limit_premium_bps,
            fee_outputs: vec![TxOutput::new(fee, key(FEE).p2pkh_locking_bytecode()).unwrap()],
        });
        plan.unwrap().unsigned
    };
    let unsigned = prepare(PRICE, 4, 10_000);
    let request = json!({
        "offer": offer,
        "lots": 4,
        "coins": coins,
        "changeAddress": address(WALLET),
        "transactionHex": unsigned.transaction.encode_hex(),
        "tick": PRICE.tick(),
        "now": NOW,
    });
    let answer = ok("takeOffer", request.clone());
    assert_eq!(transaction_of(&answer), unsigned.transaction);
    let contract =
        locking_bytecode_to_address("bchtest", &unsigned.transaction.outputs[0].locking_field);
    assert_eq!(answer["contractAddress"], json!(contract.unwrap()));
    let taken = signed(&answer, &coins);
    for index in [0, 2] {
        taken.verify_p2pkh_input(index, &unsigned.sources).unwrap();
    }
    // A price from a minute ago is a fine start.
    let mut earlier = request.clone();
    earlier["transactionHex"] = json!(prepare(EARLIER, 4, 10_000).transaction.encode_hex());
    assert!(ask("takeOffer", earlier).is_ok());

    let other = |lots, fee| json!(prepare(PRICE, lots, fee).transaction.encode_hex());
    let refused = |field: &str, value: Value, why| {
        refused("takeOffer", &request, |ask| ask[field] = value, why)
    };
    let different = "a different transaction than requested";
    refused("transactionHex", other(5, 10_000), different);
    refused("transactionHex", other(4, 2_000_000), "at most");
    refused("changeAddress", json!(address(WALLET_2)), different);
    refused("coins", json!(coins[..1]), different);
    refused("coins", json!([]), "at least one coin");
    refused("tick", EURO.tick(), "not signed by the oracle");
    refused("now", json!(OLD), "seconds ago");

    // What the page says it can cost at most leaves room for a price 2% lower.
    let terms = &offer.terms;
    let funds = ok(
        "takeFunds",
        json!({ "terms": terms, "price": 18_038, "lots": 4 }),
    );
    let limit = take_cost_limit(terms, 17_677, 4, MAX_FEE_BPS);
    assert_eq!(funds, json!(limit.to_string()));
}

#[test]
fn a_cancel_brings_the_coins_home() {
    let offer = offer_of(WALLET, Side::Short);
    let answer = ok("cancelOffer", json!({ "offer": offer }));
    let cancel = transaction_of(&answer);
    assert_eq!(cancel.inputs[0].outpoint(), offer.id);
    let [home] = cancel.outputs.as_slice() else {
        panic!("{cancel:?}");
    };
    assert_eq!(home.locking_field, key(WALLET).p2pkh_locking_bytecode());
    let fee: u64 = answer["minerFee"].as_str().unwrap().parse().unwrap();
    assert_eq!(home.value + fee, offer.satoshis as u64);
    assert!(fee < 2_000);
    assert_eq!(
        answer["signers"],
        json!([[0, key(WALLET).public_key_hex()]])
    );
    // The wallet is told which contract it signs for.
    let source = &request_of(&answer)["sourceOutputs"][0];
    assert_eq!(source["contract"]["abiFunction"]["name"], "cancel");
}

const LOTS: i64 = 4;

fn order(coins: &[WalletCoin]) -> Order {
    Order {
        id: "o-1".into(),
        series_id: SERIES.into(),
        side: Side::Short,
        lots: LOTS as u64,
        limit_premium_bps: 25,
        trader_pubkey: coins[0].public_key.clone(),
        received_at_ms: 0,
        seq: 0,
        funding_outpoints: outpoints(coins),
        signature: String::new(),
    }
}

/// The server's check of what a wallet sent as a signature.
fn proves(answer: &Value, coins: &[WalletCoin], digest: &[u8; 32]) -> bool {
    let proof = decode_proof(&signed(answer, coins).encode_hex()).unwrap();
    check_proof(&proof, digest, &coins[0].public_key, &sources(coins)).is_ok()
}

#[test]
fn orders_and_cancels_are_signed_with_every_coin() {
    let coins = [coin(WALLET, 8, 60_000_000), coin(WALLET_2, 9, 40_000_000)];
    let order = order(&coins);
    let new = json!({
        "id": order.id,
        "seriesId": order.series_id,
        "side": order.side,
        "lots": order.lots,
        "limitPremiumBps": order.limit_premium_bps,
        "traderPubkey": order.trader_pubkey,
        "fundingOutpoints": order.funding_outpoints,
    });
    let answer = ok("proveOrder", json!({ "order": new, "coins": coins }));
    let digest = order_signing_digest(&order);
    assert!(proves(&answer, &coins, &digest));
    let other = Order { lots: 5, ..order };
    assert!(!proves(&answer, &coins, &order_signing_digest(&other)));

    let answer = ok(
        "proveCancel",
        json!({ "orderId": "o-1", "coins": coins[1..] }),
    );
    assert!(proves(&answer, &coins[1..], &cancel_signing_digest("o-1")));
    assert!(!proves(&answer, &coins[1..], &cancel_signing_digest("o-2")));
    let nothing = json!({ "orderId": "o-1", "coins": [] });
    assert!(ask("proveCancel", nothing).is_err());
}

/// The contract the server makes when an order of the wallet is matched.
fn matched_contract() -> (Contract, i64) {
    let nominal_units = LOTS * 1_000;
    let start = parse_price_message(EARLIER.0).unwrap();
    let nominal = i128::from(nominal_units) * 100_000_000;
    let premium = premium_satoshis(nominal, start.price.into(), 25) as i64;
    let terms = NewContract {
        offer_id: "o-1".into(),
        unit_code: "USD".into(),
        oracle_public_key: DOLLAR_ORACLE.into(),
        attestation_scaling: 100,
        mode: Mode::Long,
        maker_side: Side::Short,
        short_payout_address: address(WALLET),
        long_payout_address: address(OTHER),
        short_public_key: key(WALLET).public_key_hex(),
        long_public_key: key(OTHER).public_key_hex(),
        enable_mutual_redemption: true,
        nominal_units: nominal_units as f64,
        start: EARLIER.price(),
        maturity_timestamp: start.timestamp + 7 * 86_400,
        low_multiplier: 0.75,
        high_multiplier: 10.0,
        maker_premium_bps: 25,
        premium_satoshis: Some(premium),
        bch_usd_price: None,
    };
    let contract = create_contract(&terms, &FeeConfig::default(), Network::Chipnet, 1).unwrap();
    (contract, premium)
}

fn funding_side(owner: u8, coins: &[WalletCoin]) -> FundingSide {
    let input = |coin: Coin| FundingInput {
        txid: coin.txid,
        vout: coin.vout,
        satoshis: coin.satoshis,
        locking_bytecode_hex: hex::encode(coin.locking_bytecode),
    };
    FundingSide {
        inputs: locked(coins).into_iter().map(input).collect(),
        change_address: address(owner),
        submitted_at_ms: 0,
        signed: false,
        signed_transaction_hex: None,
    }
}

/// The session of a contract once both sides have named their coins.
fn session_of(sides: (FundingSide, FundingSide)) -> FundingSession {
    FundingSession {
        status: SessionStatus::CollectingSignatures,
        inputs_deadline_ms: 0,
        signing_deadline_ms: None,
        short: Some(sides.0),
        long: Some(sides.1),
        unsigned_transaction_hex: None,
        wallet_connect_requests: None,
        funding_tx_id: None,
        error: None,
        defaulted_side: None,
    }
}

#[test]
fn a_matched_contract_is_funded_only_as_it_was_ordered() {
    let coins = [coin(WALLET, 8, 60_000_000), coin(WALLET_2, 9, 40_000_000)];
    let theirs = [coin(OTHER, 10, 90_000_000)];
    let (mut contract, premium) = matched_contract();
    let request = |contract: &Contract| {
        let order = json!({ "seriesId": SERIES, "lots": LOTS, "limitPremiumBps": 25 });
        json!({
            "contract": contract,
            "side": "short",
            "agreed": { "order": order },
            "coins": coins,
            "changeAddress": address(WALLET),
            "tick": PRICE.tick(),
            "now": NOW,
        })
    };
    let committed = request(&contract);
    let answer = ok("commitCoins", committed.clone());
    let digest = |change: u8| {
        funding_inputs_signing_digest(
            &contract.contract_address,
            Side::Short,
            &outpoints(&coins),
            &address(change),
        )
    };
    assert!(proves(&answer, &coins, &digest(WALLET)));
    assert!(!proves(&answer, &coins, &digest(OTHER)));

    let waiting = "not ready yet";
    refused("fundContract", &committed, |_| (), waiting);
    let sides = (funding_side(WALLET, &coins), funding_side(OTHER, &theirs));
    let plan = plan_funding(&contract, premium, &sides.0, &sides.1).unwrap();
    let mut session = session_of(sides);
    contract.funding_session = Some(session.clone());
    refused("fundContract", &request(&contract), |_| (), waiting);
    session.unsigned_transaction_hex = Some(plan.unsigned_hex());
    contract.funding_session = Some(session);
    let funded = request(&contract);
    let answer = ok("fundContract", funded.clone());
    let half = signed(&answer, &coins).encode_hex();
    check_signed_side(&plan, &half, Side::Short).unwrap();
    // The wallet hears what the coins of both sides hold.
    let told = &request_of(&answer)["sourceOutputs"];
    for (index, source) in plan.unsigned.sources.iter().enumerate() {
        let value = format!("<bigint: {}n>", source.value);
        assert_eq!(told[index]["valueSatoshis"], json!(value));
    }

    for method in ["commitCoins", "fundContract"] {
        let refused = |change: fn(&mut Value), why| refused(method, &funded, change, why);
        refused(
            |ask| ask["agreed"]["order"]["lots"] = json!(LOTS - 1),
            "you ordered 3",
        );
        refused(
            |ask| ask["side"] = json!("long"),
            "your key on the long side",
        );
        refused(
            |ask| ask["agreed"]["order"]["seriesId"] = json!("USD-LONG_4X-1D"),
            "the terms of USD-LONG_4X-1D",
        );
        refused(|ask| ask["coins"] = json!([]), "at least one coin");
        refused(|ask| ask["tick"] = EURO.tick(), "not signed by the oracle");
        refused(|ask| ask["now"] = json!(OLD), "seconds ago");
        refused(
            |ask| ask["contract"]["startingOracleSignature"] = json!(PRICE.1),
            "not signed by the oracle",
        );
    }
    let refused = |change: fn(&mut Value), why| refused("fundContract", &funded, change, why);
    refused(
        |ask| ask["agreed"]["order"]["limitPremiumBps"] = json!(-85),
        "costs you",
    );
    refused(
        |ask| ask["changeAddress"] = json!(address(FEE)),
        "costs you",
    );
    refused(
        |ask| ask["contract"]["fundingSession"]["long"] = Value::Null,
        "does not say what",
    );
}

/// The wallet takes an offer: it protects what a tenth of a BCH covers against a
/// fall of 25%, for two hours.
#[test]
fn a_contract_with_free_terms_is_funded_only_as_it_was_agreed() {
    let coins = [coin(WALLET_2, 8, 60_000_000), coin(WALLET, 9, 40_000_000)];
    let theirs = [coin(OTHER, 10, 90_000_000)];
    let agreed = DirectTerms {
        unit_code: "USD".into(),
        maker_side: Side::Long,
        mode: Mode::Hedge,
        collateral_bch: 0.1,
        low_liquidation_price_multiplier: 0.75,
        high_liquidation_price_multiplier: 10.0,
        duration_in_seconds: 7_200,
        maker_premium_bps: 50,
    };
    let funds = json!({ "terms": agreed, "side": "short", "price": 18_038 });
    let funds = ok("directFunds", funds);
    let funds: i64 = funds.as_str().unwrap().parse().unwrap();
    // Three times as much as the other side, the premium, and at most 1% of a fee.
    assert!((30_050_000..30_500_000).contains(&funds), "{funds}");

    let start = parse_price_message(EARLIER.0).unwrap();
    let oracle = optn_core::oracle::public_oracles();
    let oracle = oracle.iter().find(|o| o.public_key == DOLLAR_ORACLE);
    let new = NewContract {
        offer_id: "optn_1".into(),
        unit_code: "USD".into(),
        oracle_public_key: DOLLAR_ORACLE.into(),
        attestation_scaling: 100,
        mode: agreed.mode,
        maker_side: agreed.maker_side,
        short_payout_address: address(WALLET_2),
        long_payout_address: address(OTHER),
        short_public_key: key(WALLET_2).public_key_hex(),
        long_public_key: key(OTHER).public_key_hex(),
        enable_mutual_redemption: true,
        nominal_units: agreed.economy(oracle.unwrap(), start.price).nominal_units,
        start: EARLIER.price(),
        maturity_timestamp: start.timestamp + agreed.duration_in_seconds,
        low_multiplier: 0.75,
        high_multiplier: 10.0,
        maker_premium_bps: 50,
        premium_satoshis: None,
        bch_usd_price: None,
    };
    let mut contract = create_contract(&new, &FeeConfig::default(), Network::Chipnet, 1).unwrap();
    let sides = (funding_side(WALLET_2, &coins), funding_side(OTHER, &theirs));
    let premium = contract.maker_premium_satoshis;
    let plan = plan_funding(&contract, premium, &sides.0, &sides.1).unwrap();
    let mut session = session_of(sides);
    session.unsigned_transaction_hex = Some(plan.unsigned_hex());
    contract.funding_session = Some(session);
    let request = json!({
        "contract": contract,
        "side": "short",
        "agreed": { "offer": agreed },
        "coins": coins,
        "changeAddress": address(WALLET_2),
        "tick": PRICE.tick(),
        "now": NOW,
    });
    let committed = ok("commitCoins", request.clone());
    let digest = funding_inputs_signing_digest(
        &contract.contract_address,
        Side::Short,
        &outpoints(&coins),
        &address(WALLET_2),
    );
    assert!(proves(&committed, &coins, &digest));
    let funded = ok("fundContract", request.clone());
    let half = signed(&funded, &coins).encode_hex();
    check_signed_side(&plan, &half, Side::Short).unwrap();
    let prompt = request_of(&funded)["userPrompt"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        prompt.starts_with("Fund OPTN Hedge contract: short 54.1"),
        "{prompt}"
    );

    for method in ["commitCoins", "fundContract"] {
        let refused = |change: fn(&mut Value), why| refused(method, &request, change, why);
        let other_terms = "does not have the terms of the offer";
        refused(
            |ask| ask["agreed"]["offer"]["durationInSeconds"] = json!(7_201),
            other_terms,
        );
        refused(
            |ask| ask["agreed"]["offer"]["collateralBch"] = json!(0.11),
            other_terms,
        );
        refused(
            |ask| ask["contract"]["shortPayoutAddress"] = json!(address(OTHER)),
            "does not pay out to the address of your key",
        );
        refused(
            |ask| ask["contract"]["oraclePublicKey"] = json!(key(1).public_key_hex()),
            "does not know the oracle",
        );
        refused(|ask| ask["now"] = json!(OLD), "seconds ago");
    }
    // The premium is not in the script. It shows in what the funding costs.
    let dearer = |ask: &mut Value| ask["agreed"]["offer"]["makerPremiumBps"] = json!(-500);
    refused("fundContract", &request, dearer, "costs you");
}

#[test]
fn an_early_close_shows_what_each_side_gets() {
    let (mut contract, _) = matched_contract();
    contract.funding_tx_id = Some(hex::encode([0xcd; 32]));
    contract.funding_output_index = Some(0);
    contract.funding_satoshis = Some(contract.output_satoshis() as i64);
    for (kind, name, price) in [
        (
            MutualCloseKind::EarlyMaturation,
            "early_maturation",
            Some(18_038),
        ),
        (MutualCloseKind::Refund, "refund", None),
    ] {
        let plan = plan_mutual_close(&contract, kind, price).unwrap();
        for (side, owner) in [(Side::Short, WALLET), (Side::Long, OTHER)] {
            let mut request = json!({ "contract": contract, "kind": name, "side": side });
            if let Some(price) = price {
                request["settlementPrice"] = json!(price.to_string());
            }
            let answer = ok("closeContract", request);
            assert_eq!(
                transaction_of(&answer).stripped(),
                plan.unsigned.transaction
            );
            assert_eq!(answer["signers"], json!([[0, key(owner).public_key_hex()]]));
            let paid = |index: usize| plan.unsigned.transaction.outputs[index].value;
            let payouts = json!({ "short": paid(0).to_string(), "long": paid(1).to_string() });
            assert_eq!(answer["payouts"], payouts);
        }
    }
    let priceless = json!({ "contract": contract, "kind": "early_maturation", "side": "short" });
    assert!(ask("closeContract", priceless).is_err());
}

#[test]
fn a_price_to_close_at_comes_from_the_oracle_of_the_contract() {
    let request = json!({ "oraclePublicKey": DOLLAR_ORACLE, "tick": PRICE.tick(), "now": NOW });
    assert_eq!(ok("signedPrice", request.clone()), json!(18_038));
    let refused = |change: fn(&mut Value), why| refused("signedPrice", &request, change, why);
    refused(|ask| ask["tick"] = EURO.tick(), "not signed by the oracle");
    refused(
        |ask| ask["oraclePublicKey"] = json!(key(1).public_key_hex()),
        "does not know the oracle",
    );
    refused(|ask| ask["now"] = json!(OLD), "seconds ago");
}
