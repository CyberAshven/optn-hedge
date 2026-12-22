//! The bot's decisions: what to quote, which coin to use, what a contract
//! waits for and which offers to take.

use optn_core::offer::Coin;
use optn_core::offer_series::{OnchainOffer, OnchainOfferStatus};
use optn_core::series::Side;
use optn_core::types::{Contract, ContractStatus};
use optn_mm::{choose_coin, funding_action, lots_to_take, quote_limits, FundingAction};
use serde_json::{json, Value};
use std::collections::HashSet;

#[test]
fn quotes_straddle_mid_by_the_half_spread() {
    assert_eq!(quote_limits(0, 25), (-25, 25));
    assert_eq!(quote_limits(40, 10), (30, 50));
    assert_eq!(quote_limits(-15, 0), (-15, -15));
}

fn coin(id: &str, satoshis: i64) -> Coin {
    Coin {
        txid: id.repeat(32),
        vout: 0,
        satoshis,
        locking_bytecode: Vec::new(),
    }
}

#[test]
fn picks_the_smallest_free_coin_that_covers_the_order() {
    let coins = [
        coin("aa", 1_000),
        coin("bb", 999),
        coin("cc", 5_000),
        coin("dd", 1_001),
    ];
    let mut reserved = HashSet::new();
    let pick = |reserved: &HashSet<String>, required| {
        choose_coin(&coins, reserved, required).map(|coin| coin.satoshis)
    };
    assert_eq!(pick(&reserved, 999), Some(999));
    assert_eq!(pick(&reserved, 1_000), Some(1_000));
    assert_eq!(pick(&reserved, 1_001), Some(1_001));
    assert_eq!(pick(&reserved, 5_000), Some(5_000));
    assert_eq!(pick(&reserved, 5_001), None);
    reserved.insert(coins[0].outpoint());
    assert_eq!(pick(&reserved, 1_000), Some(1_001));
}

const SHORT_KEY: &str = "02short";
const LONG_KEY: &str = "03long";

/// A real contract record, waiting for funding of `session`.
fn contract(session: Value) -> Contract {
    let vectors: Value = serde_json::from_str(include_str!(
        "../../optn-core/tests/vectors/typescript.json"
    ))
    .unwrap();
    let mut record = vectors["contracts"][0]["contract"].clone();
    record["shortMutualRedeemPublicKey"] = json!(SHORT_KEY);
    record["longMutualRedeemPublicKey"] = json!(LONG_KEY);
    record["shortOrderId"] = json!("o-short");
    record["longOrderId"] = json!("o-long");
    if !session.is_null() {
        record["fundingSession"] = session;
        record["fundingSession"]["inputsDeadlineMs"] = json!(1);
    }
    serde_json::from_value(record).unwrap()
}

fn side(signed: bool) -> Value {
    let mut side = json!({
        "inputs": [{ "txid": "ab", "vout": 0, "satoshis": "1", "lockingBytecodeHex": "" }],
        "changeAddress": "",
        "submittedAtMs": 1,
    });
    if signed {
        side["signedTransactionHex"] = json!("00");
    }
    side
}

#[test]
fn funding_actions_follow_the_session() {
    let long_inputs = FundingAction::SubmitInputs {
        side: Side::Long,
        order_id: "o-long",
    };
    let fresh = contract(Value::Null);
    assert_eq!(funding_action(&fresh, LONG_KEY), long_inputs);
    assert_eq!(funding_action(&fresh, "02other"), FundingAction::Nothing);

    // The short side's inputs are in; the long side's are missing.
    let waiting = contract(json!({ "status": "collecting_inputs", "short": side(false) }));
    assert_eq!(funding_action(&waiting, SHORT_KEY), FundingAction::Nothing);
    assert_eq!(funding_action(&waiting, LONG_KEY), long_inputs);

    // Each side signs once.
    let signing = contract(json!({
        "status": "collecting_signatures",
        "unsignedTransactionHex": "00",
        "short": side(false),
        "long": side(true),
    }));
    let short_signs = FundingAction::Sign {
        side: Side::Short,
        order_id: "o-short",
    };
    assert_eq!(funding_action(&signing, SHORT_KEY), short_signs);
    assert_eq!(funding_action(&signing, LONG_KEY), FundingAction::Nothing);

    let failed = contract(json!({ "status": "failed", "short": side(false) }));
    assert_eq!(funding_action(&failed, LONG_KEY), FundingAction::Nothing);
    let mut funded = fresh;
    funded.status = ContractStatus::Funded;
    assert_eq!(funding_action(&funded, SHORT_KEY), FundingAction::Nothing);
}

fn offer(name: usize) -> OnchainOffer {
    let vectors: Value =
        serde_json::from_str(include_str!("../../optn-core/tests/vectors/take.json")).unwrap();
    let mut offer = vectors[name]["offer"].clone();
    for (name, value) in [
        ("satoshis", json!("1")),
        ("originalLots", json!(10)),
        ("address", json!("")),
        ("seq", json!(1)),
        ("createdAtMs", json!(0)),
        ("fills", json!([])),
    ] {
        offer[name] = value;
    }
    serde_json::from_value(offer).unwrap()
}

#[test]
fn takes_only_offers_at_least_as_good_as_its_own_quotes() {
    let series = ["USD-HEDGE-7D".to_string()];
    let now = 1_800_000_100;
    let lots =
        |offer: &OnchainOffer, limits, max| lots_to_take(offer, "02bot", &series, limits, max, now);
    let short = offer(0); // pays up to 15 bps, 10 lots, at least 1
    assert_eq!(lots(&short, (-15, 15), 4), Some(4));
    assert_eq!(lots(&short, (-16, 16), 4), None);
    let long = offer(1); // wants at least 15 bps
    assert_eq!(lots(&long, (15, 65), 4), Some(4));
    assert_eq!(lots(&long, (14, 64), 4), None);

    let mut strict = short.clone();
    strict.terms.min_fill_lots = 5;
    assert_eq!(lots(&strict, (-15, 15), 4), None);
    assert_eq!(lots(&strict, (-15, 15), 5), Some(5));
    strict.terms.lots = 3; // what is left may always be taken whole
    assert_eq!(lots(&strict, (-15, 15), 4), Some(3));
    assert_eq!(lots(&short, (-15, 15), 0), None);

    let refused: [fn(&mut OnchainOffer); 5] = [
        |o| o.status = OnchainOfferStatus::Filled,
        |o| o.series_id = "USD-HEDGE-1D".into(),
        |o| o.terms.owner_pubkey = "02bot".into(),
        |o| o.terms.valid_from = 1_800_000_101,
        |o| o.terms.valid_until = 1_800_000_100,
    ];
    for change in refused {
        let mut offer = short.clone();
        change(&mut offer);
        assert_eq!(lots(&offer, (-15, 15), 4), None);
    }
}
