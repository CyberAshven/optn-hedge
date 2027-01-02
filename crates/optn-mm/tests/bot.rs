// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! The bot's decisions: what to quote, which coin to use, what a contract
//! waits for and which offers to take.

use optn_core::address::Network;
use optn_core::draft::TOKEN_OUTPUT_SATOSHIS;
use optn_core::offer::Coin;
use optn_core::offer_series::{OnchainOffer, OnchainOfferStatus};
use optn_core::option::{Clock, OptionTerms, SETTLE_SECONDS};
use optn_core::series::Side;
use optn_core::tx::{Assets, TokenAmount};
use optn_core::types::{Contract, ContractStatus};
use optn_mm::keeper::{affordable_payout, Rate, USUAL_COSTS};
use optn_mm::solver::Market;
use optn_mm::{
    choose_coin, funding_action, is_wanted, lots_to_take, quote_limits, BookOrder, Config,
    FundingAction,
};
use serde_json::{json, Value};
use std::collections::HashSet;

#[test]
fn quotes_straddle_mid_by_the_half_spread() {
    assert_eq!(quote_limits(0, 25), (-25, 25));
    assert_eq!(quote_limits(40, 10), (30, 50));
    assert_eq!(quote_limits(-15, 0), (-15, -15));
}

/// After a restart with other settings the old quotes have to go.
#[test]
fn a_quote_stays_only_while_the_settings_ask_for_it() {
    let config = Config {
        series: vec!["USD-HEDGE-1D".into(), "USD-HEDGE-7D".into()],
        lots: 10,
        mid_bps: 5,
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
    };
    let is_wanted_with = |changes: Value| {
        let mut order = json!({
            "id": "a", "seriesId": "USD-HEDGE-7D", "side": "short", "lots": 10,
            "limitPremiumBps": -20, "traderPubkey": "02", "fundingOutpoints": [],
            "signature": "", "filledLots": 0,
        });
        let changes = changes.as_object().unwrap().clone();
        order.as_object_mut().unwrap().extend(changes);
        let order: BookOrder = serde_json::from_value(order).unwrap();
        is_wanted(&order, &config)
    };
    assert!(is_wanted_with(json!({})));
    assert!(is_wanted_with(
        json!({"side": "long", "limitPremiumBps": 30})
    ));
    for changes in [
        json!({"side": "long"}),
        json!({"limitPremiumBps": -19}),
        json!({"limitPremiumBps": -21}),
        json!({"lots": 9}),
        json!({"lots": 11}),
        json!({"filledLots": 1}),
        json!({"seriesId": "USD-HEDGE-30D"}),
    ] {
        assert!(!is_wanted_with(changes.clone()), "{changes}");
    }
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
    json!({
        "inputs": [{ "txid": "ab", "vout": 0, "satoshis": "1", "lockingBytecodeHex": "" }],
        "changeAddress": "",
        "submittedAtMs": 1,
        "signed": signed,
    })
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

/// The right to swap one BCH and 400 dollars, and what the writer locked for it.
fn option(is_call: bool) -> (OptionTerms, Assets) {
    let bitcoin = Assets {
        satoshis: 100_000_000,
        token: None,
    };
    let dollars = Assets {
        satoshis: TOKEN_OUTPUT_SATOSHIS,
        token: Some(TokenAmount {
            category: "cd".repeat(32),
            amount: 40_000,
        }),
    };
    let (strike, collateral) = match is_call {
        true => (dollars, bitcoin),
        false => (bitcoin, dollars),
    };
    let terms = OptionTerms {
        writer_pubkey: format!("02{}", "ab".repeat(32)),
        premium_satoshis: 1_000,
        offer_end: 1_800_000_000,
        expiry: 1_800_100_000,
        strike,
        fee: None,
        early: None,
    };
    (terms, collateral)
}

#[test]
fn the_holder_gets_what_the_swap_gains_less_the_margin_and_the_costs() {
    let with_costs = |is_call, price, margin_bps, seconds, costs| {
        let (terms, collateral) = option(is_call);
        let rate = Rate {
            price,
            margin_bps,
            clock: Clock::Time(terms.expiry + seconds),
        };
        affordable_payout(&terms, &collateral, &rate, costs)
    };
    let at =
        |is_call, price, margin, seconds| with_costs(is_call, price, margin, seconds, USUAL_COSTS);
    let last = SETTLE_SECONDS - 1;
    // One BCH and 2,000 sats at 300.00 are 30,000.6 cents.
    assert_eq!(at(false, 30_000, 0, last), Some(40_000 - 30_001));
    assert_eq!(at(false, 30_000, 50, last), Some(40_000 - 30_151));
    // 400.00 at 500.00 are 0.8 BCH.
    assert_eq!(at(true, 50_000, 0, last), Some(20_000_000 - 2_000));
    assert_eq!(at(true, 50_000, 50, last), Some(19_600_000 - 2_000));
    // Costs of 100,000 sats are 30 cents.
    assert_eq!(with_costs(false, 30_000, 0, last, 100_000), Some(9_970));
    assert_eq!(with_costs(true, 50_000, 0, last, 9_000), Some(19_991_000));
    // Worth nothing, or less than the margin and the costs.
    assert_eq!(at(false, 40_000, 0, last), None);
    assert_eq!(at(false, 39_998, 0, last), Some(1));
    assert_eq!(at(false, 39_999, 0, last), None);
    assert_eq!(at(true, 40_000, 0, last), None);
    assert_eq!(at(true, 30_000, 50, last), None);
    assert_eq!(at(true, 0, 0, last), None);
}

#[test]
fn an_option_is_settled_once_its_share_has_come_down_to_that() {
    for is_call in [false, true] {
        let (terms, collateral) = option(is_call);
        let price = if is_call { 45_000 } else { 36_000 };
        let payout = |time| {
            let rate = Rate {
                price,
                margin_bps: 0,
                clock: Clock::Time(time),
            };
            affordable_payout(&terms, &collateral, &rate, USUAL_COSTS)
        };
        let share = |time| {
            let share = terms.holder_share(&collateral, Clock::Time(time));
            share.unwrap().amount()
        };
        let window = terms.expiry..terms.expiry + SETTLE_SECONDS;
        let first = window.clone().find(|&time| payout(time).is_some()).unwrap();
        let paid = payout(first).unwrap();
        assert!(share(first) <= paid && share(first - 1) > paid);
        // The payout does not depend on the time, only whether there is one.
        assert!(window
            .clone()
            .skip_while(|&t| t < first)
            .all(|t| payout(t) == Some(paid)));
        assert_eq!(payout(window.start - 1), None);
        assert_eq!(payout(window.end), None);
        // About a tenth in the money takes a little over eight hours.
        assert!(
            (28_000..30_000).contains(&(first - terms.expiry)),
            "{first}"
        );
    }
}
