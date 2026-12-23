//! Holds the core to what the TypeScript code and the vendored AnyHedge library
//! compute for the same inputs.
//!
//! `vectors/typescript.json` comes from the TypeScript server that this core replaced,
//! `vectors/anyhedge.json` from the library itself. Both were written by scripts next to
//! that server and stay as they are: neither the library nor the contract changes. The
//! page still computes some of it in TypeScript; `packages/shared` tests that against
//! the same two files.

use optn_core::address::{address_to_locking_bytecode, locking_bytecode_to_address, Network};
use optn_core::anyhedge::{
    build_settlement, create_contract, evaluate_settlement, scan_for_settlement, NewContract,
};
use optn_core::checks::{take_cost_limit, MAX_FEE_BPS};
use optn_core::crypto::{hash160, parse_public_key, sha256, Key};
use optn_core::economy::{
    economy_from_collateral, long_leverage_to_low_multiplier, payout_curve,
    protection_to_low_multiplier, short_leverage_to_high_multiplier, EconomyRequest, PayoutTerms,
};
use optn_core::fees::FeeConfig;
use optn_core::funding::{plan_funding, wallet_request};
use optn_core::mutual_close::plan_mutual_close;
use optn_core::offer::{
    build_fill, build_offer_cancel, build_offer_funding, build_offer_refund, decode_announcement,
    hedge_amounts, hedge_redeem_script, legs_for_take, Coin, FillLeg, FillRequest, OfferCoin,
    OfferShape, OfferTerms, Party,
};
use optn_core::offer_series::{
    build_offer_terms, max_offer_window_seconds, offer_fee_bps, offer_shape_for_series,
    series_of_shape, OfferTermsRequest,
};
use optn_core::oracle::{parse_price_message, public_oracles, Oracle, SignedPrice};
use optn_core::proof::build_proof;
use optn_core::script::{p2pkh_locking_bytecode, p2sh32_locking_bytecode};
use optn_core::series::{funding_inputs_signing_digest, list_series_ids, parse_series_id, Side};
use optn_core::tx::TxOutput;
use optn_core::types::{
    Contract, FundingInput, FundingSide, Mode, MutualCloseKind, SettlementEvaluation,
};
use serde::de::DeserializeOwned;
use serde_json::Value;

const START: i64 = 1_800_000_000;
const NOW_MS: i64 = 1_800_000_000_123;

fn vectors(name: &str) -> Value {
    let mut all: Value = serde_json::from_str(include_str!("vectors/typescript.json")).unwrap();
    all[name].take()
}

fn list(value: &Value) -> &[Value] {
    value.as_array().expect("a list")
}

fn text(value: &Value) -> &str {
    value.as_str().expect("text")
}

fn int(value: &Value) -> i64 {
    match value {
        Value::String(text) => text.parse().expect("a whole number"),
        other => other.as_i64().expect("a whole number"),
    }
}

fn float(value: &Value) -> f64 {
    value.as_f64().expect("a number")
}

fn read<T: DeserializeOwned>(value: &Value) -> T {
    serde_json::from_value(value.clone()).unwrap()
}

fn key(byte: u8) -> Key {
    Key::from_secret(&[byte; 32]).unwrap()
}

fn locking(byte: u8) -> Vec<u8> {
    key(byte).p2pkh_locking_bytecode()
}

fn address(byte: u8) -> String {
    locking_bytecode_to_address("bitcoincash", &locking(byte)).unwrap()
}

fn signed_price(oracle: u8, timestamp: i64, price: i64) -> SignedPrice {
    let numbers = [timestamp, 100, 100, price];
    let message = numbers.map(|number| (number as i32).to_le_bytes()).concat();
    SignedPrice {
        signature_hex: hex::encode(key(oracle).sign_schnorr(&sha256(&message))),
        message_hex: hex::encode(message),
    }
}

/// JSON text inside JSON is compared by content: the order of keys carries no meaning.
fn parsed(value: &Value) -> Value {
    serde_json::from_str(text(value)).unwrap()
}

fn fee_config(name: &str) -> FeeConfig {
    let mut config = FeeConfig::default();
    config.recipients.clear();
    if name != "none" {
        for (id, byte) in [("recipient-a", 0x11), ("recipient-b", 0x22)] {
            let locking = p2pkh_locking_bytecode(&[byte; 20]);
            let address = locking_bytecode_to_address("bitcoincash", &locking).unwrap();
            config.add_recipient(id.into(), address);
        }
        assert_eq!(config.recipients.len(), 2);
    }
    match name {
        "double" => config.multiplier = 2.0,
        "flat" => config.bps = 25,
        "capped" => config.max_usd = 1.5,
        _ => (),
    }
    config
}

fn funding_side(coins: &Value, owner: u8) -> FundingSide {
    FundingSide {
        inputs: list(coins).iter().map(read::<FundingInput>).collect(),
        change_address: address(owner),
        submitted_at_ms: 0,
        signed: false,
        signed_transaction_hex: None,
    }
}

fn create(vector: &Value) -> Contract {
    let case = &vector["case"];
    let expected = &vector["contract"];
    let terms = NewContract {
        offer_id: text(&expected["offerId"]).into(),
        unit_code: "USD".into(),
        oracle_public_key: key(1).public_key_hex(),
        attestation_scaling: 100,
        mode: read::<Mode>(&case["mode"]),
        maker_side: read::<Side>(&case["makerSide"]),
        short_payout_address: address(2),
        long_payout_address: address(3),
        short_public_key: key(2).public_key_hex(),
        long_public_key: key(3).public_key_hex(),
        enable_mutual_redemption: true,
        nominal_units: float(&case["units"]),
        start: SignedPrice {
            message_hex: text(&expected["startingOracleMessage"]).into(),
            signature_hex: text(&expected["startingOracleSignature"]).into(),
        },
        maturity_timestamp: START + int(&case["duration"]),
        low_multiplier: float(&case["low"]),
        high_multiplier: float(&case["high"]),
        maker_premium_bps: int(&case["premiumBps"]),
        premium_satoshis: case["premium"].as_i64(),
        bch_usd_price: Some(float(&case["startPrice"]) / 100.0),
    };
    let fees = fee_config(text(&case["fees"]));
    create_contract(&terms, &fees, Network::Mainnet, NOW_MS).unwrap()
}

#[test]
fn contracts_and_their_records_are_the_same() {
    for vector in list(&vectors("contracts")) {
        let name = text(&vector["case"]["name"]);
        let contract = create(vector);
        let mut ours = serde_json::to_value(&contract).unwrap();
        let mut theirs = vector["contract"].clone();
        let data = |record: &mut Value| parsed(&record["contractDataJson"].take());
        assert_eq!(data(&mut ours), data(&mut theirs), "{name}: contract data");
        assert_eq!(ours, theirs, "{name}: record");
        // What the TypeScript server stored reads back without a loss.
        let stored: Contract = read(&vector["contract"]);
        assert_eq!(serde_json::to_value(&stored).unwrap(), vector["contract"]);
    }
}

/// 300 contracts across the shapes of the series, both ways the core makes one: from the
/// terms of a trade, and as the covenant of an offer demands it.
#[test]
fn random_contracts_are_those_of_the_library() {
    let vectors: Value = serde_json::from_str(include_str!("vectors/anyhedge.json")).unwrap();
    let public_key = |name: &str| text(&vectors["keys"][name]).to_string();
    let oracle_public_key = public_key("oraclePublicKey");
    let (short, long) = (public_key("shortPublicKey"), public_key("longPublicKey"));
    let contracts = list(&vectors["contracts"]);
    assert_eq!(contracts.len(), 300);
    for vector in contracts {
        let field = |name: &str| int(&vector[name]);
        let shape = OfferShape {
            oracle_public_key: oracle_public_key.clone(),
            nominal_units_per_lot: 1_000,
            low_liquidation_bps: field("lowLiquidationBps"),
            high_liquidation_bps: field("highLiquidationBps"),
            is_simple_hedge: vector["isSimpleHedge"].as_bool().unwrap(),
            duration_in_seconds: field("durationInSeconds"),
        };
        let (start_price, lots) = (field("startPrice"), field("lots"));
        let start_timestamp = field("startTimestamp");
        let amounts = hedge_amounts(&shape, start_price, lots);
        let party = |public_key: &str| Party::from_public_key(public_key).unwrap();
        let (short_party, long_party) = (party(&short), party(&long));
        let script =
            hedge_redeem_script(&shape, &amounts, start_timestamp, &short_party, &long_party);
        let locking = p2sh32_locking_bytecode(&script.unwrap());
        let address_of_offer = locking_bytecode_to_address("bitcoincash", &locking).unwrap();
        assert_eq!(address_of_offer, text(&vector["address"]), "{vector}");
        let expected = ["shortInput", "longInput", "payoutSats"].map(|name| field(name).into());
        let ours = [amounts.short_input, amounts.long_input, amounts.payout_sats];
        assert_eq!(ours, expected, "{vector}");

        let terms = NewContract {
            offer_id: "random".into(),
            unit_code: "USD".into(),
            oracle_public_key: oracle_public_key.clone(),
            attestation_scaling: 100,
            mode: if shape.is_simple_hedge {
                Mode::Hedge
            } else {
                Mode::Long
            },
            maker_side: Side::Long,
            short_payout_address: address(4),
            long_payout_address: address(5),
            short_public_key: short.clone(),
            long_public_key: long.clone(),
            enable_mutual_redemption: true,
            nominal_units: (lots * 1_000) as f64,
            start: signed_price(3, start_timestamp, start_price),
            maturity_timestamp: start_timestamp + shape.duration_in_seconds,
            low_multiplier: shape.low_liquidation_bps as f64 / 10_000.0,
            high_multiplier: shape.high_liquidation_bps as f64 / 10_000.0,
            maker_premium_bps: 0,
            premium_satoshis: None,
            bch_usd_price: None,
        };
        let contract = create_contract(&terms, &fee_config("none"), Network::Mainnet, NOW_MS);
        let contract = contract.unwrap();
        assert_eq!(
            contract.contract_address,
            text(&vector["address"]),
            "{vector}"
        );
        let ours = [
            contract.short_input_satoshis,
            contract.long_input_satoshis,
            contract.payout_sats,
            contract.miner_cost_in_satoshis,
        ];
        let expected = ["shortInput", "longInput", "payoutSats", "minerCost"].map(field);
        assert_eq!(ours, expected, "{vector}");
    }
}

#[test]
fn funding_transactions_are_the_same() {
    for vector in list(&vectors("contracts")) {
        let contract = create(vector);
        for funding in list(&vector["funding"]) {
            let plan = plan_funding(
                &contract,
                int(&funding["premiumSatoshis"]),
                &funding_side(&funding["short"], 2),
                &funding_side(&funding["long"], 3),
            )
            .unwrap();
            assert_eq!(
                plan.unsigned_hex(),
                text(&funding["unsignedTransactionHex"])
            );
            for (side, name) in [(Side::Short, "short"), (Side::Long, "long")] {
                let request = wallet_request(&plan, &contract, side).unwrap();
                assert_eq!(
                    request.parse::<Value>().unwrap(),
                    parsed(&funding["walletConnectRequests"][name])
                );
            }
        }
    }
}

fn funded(vector: &Value) -> Contract {
    let mut contract = create(vector);
    contract.funding_tx_id = Some("cd".repeat(32));
    contract.funding_output_index = Some(0);
    contract.funding_satoshis = Some(contract.output_satoshis() as i64);
    contract
}

#[test]
fn early_closes_are_the_same() {
    for vector in list(&vectors("contracts")) {
        let contract = funded(vector);
        for close in list(&vector["closes"]) {
            let kind = read::<MutualCloseKind>(&close["kind"]);
            let plan = plan_mutual_close(&contract, kind, close["settlementPrice"].as_i64());
            let plan = plan.unwrap();
            assert_eq!(
                plan.payouts.short,
                int(&close["shortPayoutSatoshis"]).into()
            );
            assert_eq!(plan.payouts.long, int(&close["longPayoutSatoshis"]).into());
            assert_eq!(plan.unsigned_hex(), text(&close["unsignedTransactionHex"]));
            let requests = &close["walletConnectRequests"];
            for (ours, theirs) in [
                (&plan.wallet_requests.short, &requests["short"]),
                (&plan.wallet_requests.long, &requests["long"]),
            ] {
                assert_eq!(ours.parse::<Value>().unwrap(), parsed(theirs));
            }
        }
    }
}

#[test]
fn settlements_are_the_same_transactions_the_library_sends() {
    for vector in list(&vectors("contracts")) {
        let contract = funded(vector);
        for settlement in list(&vector["settlements"]) {
            let messages: Vec<SignedPrice> = read(&settlement["messages"]);
            let cursor = parse_price_message(&messages[0].message_hex).unwrap();
            let scan = scan_for_settlement(&contract, &messages, cursor.price_sequence);
            let evaluation = evaluate_settlement(&contract, &scan, NOW_MS).unwrap();
            let expected: SettlementEvaluation = read(&settlement["evaluation"]);
            assert_eq!(evaluation, expected);
            let transaction = build_settlement(&contract, &evaluation).unwrap();
            assert_eq!(
                transaction.encode_hex(),
                text(&settlement["transactionHex"])
            );
            assert_eq!(transaction.txid(), text(&settlement["txid"]));
        }
    }
}

#[test]
fn offers_and_every_way_to_spend_them_are_the_same() {
    let oracle = Oracle {
        public_key: key(1).public_key_hex(),
        ..public_oracles().remove(0)
    };
    for vector in list(&vectors("offers")) {
        let request = &vector["request"];
        let series = parse_series_id(text(&vector["seriesId"])).unwrap();
        let shape = offer_shape_for_series(&series, &oracle);
        assert_eq!(series_of_shape(&shape, &oracle), Some(series));
        let fees = FeeConfig {
            multiplier: 1.5,
            ..FeeConfig::default()
        };
        let fee_bps = offer_fee_bps(&shape, &fees);
        assert_eq!(fee_bps, int(&request["feeBps"]));
        let side = read::<Side>(&request["side"]);
        assert_eq!(
            max_offer_window_seconds(&shape, side),
            int(&vector["maxWindowSeconds"])
        );
        let terms = build_offer_terms(&OfferTermsRequest {
            shape: &shape,
            side,
            owner_pubkey: &key(5).public_key_hex(),
            lots: int(&request["lots"]),
            min_fill_lots: None,
            limit_premium_bps: int(&request["limitPremiumBps"]),
            reference_price: int(&request["referencePrice"]),
            price_range_bps: int(&request["priceRangeBps"]),
            now_seconds: int(&request["nowSeconds"]),
            valid_for_seconds: int(&request["validForSeconds"]),
            fee_bps,
        })
        .unwrap();
        assert_eq!(serde_json::to_value(&terms).unwrap(), vector["terms"]);
        assert_eq!(read::<OfferTerms>(&vector["terms"]), terms);
        assert_eq!(
            hex::encode(terms.redeem_script().unwrap()),
            text(&vector["redeemScriptHex"])
        );
        let locking_bytecode = terms.locking_bytecode().unwrap();
        assert_eq!(
            locking_bytecode_to_address("bchtest", &locking_bytecode).unwrap(),
            text(&vector["address"])
        );
        let announcement = terms.announcement().unwrap();
        assert_eq!(hex::encode(&announcement), text(&vector["announcementHex"]));
        assert_eq!(decode_announcement(&announcement), Some(terms.clone()));

        let coin = |byte: u8, vout, satoshis| Coin {
            txid: hex::encode([byte; 32]),
            vout,
            satoshis,
            locking_bytecode: locking(5),
        };
        let needed = terms.required_satoshis() as i64;
        let coins = [coin(11, 2, needed), coin(12, 0, 5_000)];
        let funding = build_offer_funding(&terms, &coins, &locking(5), None).unwrap();
        assert_eq!(funding.satoshis, int(&vector["satoshis"]));
        let hex = |unsigned: &optn_core::offer::Unsigned| unsigned.transaction.encode_hex();
        assert_eq!(hex(&funding.unsigned), text(&vector["fundingHex"]));

        let offer_coin = OfferCoin {
            txid: "07".repeat(32),
            vout: 0,
            satoshis: funding.satoshis,
        };
        let cancel = build_offer_cancel(&terms, &offer_coin).unwrap();
        assert_eq!(hex(&cancel), text(&vector["cancelHex"]));
        let refund = build_offer_refund(&terms, &offer_coin).unwrap();
        assert_eq!(hex(&refund), text(&vector["refundHex"]));

        let fill = &vector["fill"];
        let lots = int(&fill["lots"]);
        let taker = key(6);
        let taker_coins = [Coin {
            txid: "0d".repeat(32),
            vout: 1,
            satoshis: 2_000_000_000,
            locking_bytecode: locking(6),
        }];
        let leg = FillLeg::Coins {
            party: Party::from_public_key(&taker.public_key_hex()).unwrap(),
            coins: &taker_coins,
            change_locking_bytecode: locking(6),
        };
        let (short, long) = legs_for_take(&terms, &offer_coin, leg);
        let plan = build_fill(FillRequest {
            shape: &terms.shape,
            short,
            long,
            start: &read::<SignedPrice>(&fill["start"]),
            lots,
            premium_bps: terms.limit_premium_bps,
            fee_outputs: vec![TxOutput::new(1_500, locking(8)).unwrap()],
        })
        .unwrap();
        assert_eq!(
            hex::encode(&plan.hedge_script),
            text(&fill["hedgeScriptHex"])
        );
        assert_eq!(hex(&plan.unsigned), text(&fill["transactionHex"]));
        assert_eq!(plan.short_pays, int(&fill["shortPays"]).into());
        assert_eq!(plan.long_pays, int(&fill["longPays"]).into());
        assert_eq!(
            take_cost_limit(&terms, 41_100, lots, MAX_FEE_BPS),
            int(&vector["takeCostLimit"]).into()
        );
    }
}

#[test]
fn estimates_and_payout_curves_are_the_same() {
    for vector in list(&vectors("economies")) {
        let (request, expected) = (&vector["request"], &vector["economy"]);
        let economy = economy_from_collateral(&EconomyRequest {
            start_price: float(&request["startPrice"]),
            mode: read(&request["mode"]),
            side: read(&request["side"]),
            collateral_bch: float(&request["collateralBch"]),
            low_multiplier: float(&request["low"]),
            high_multiplier: float(&request["high"]),
            minimum_nominal_units: 100.0,
            maximum_nominal_units: 66_000_000.0,
        });
        for (ours, name) in [
            (economy.start_price, "startPrice"),
            (economy.low_liquidation_price, "lowLiquidationPrice"),
            (economy.high_liquidation_price, "highLiquidationPrice"),
            (economy.nominal_units_x_sats, "nominalUnitsXSatsPerBch"),
            (economy.sats_at_high, "satsForNominalUnitsAtHighLiquidation"),
            (economy.payout_sats, "payoutSats"),
            (economy.short_input, "shortInputInSatoshis"),
            (economy.long_input, "longInputInSatoshis"),
        ] {
            assert_eq!(
                ours,
                i128::from(int(&expected[name])),
                "{name} of {request}"
            );
        }
        assert_eq!(economy.nominal_units, float(&expected["nominalUnits"]));
        assert_eq!(economy.short_leverage, float(&expected["shortLeverage"]));
        assert_eq!(economy.long_leverage, float(&expected["longLeverage"]));
        let terms = PayoutTerms {
            nominal_units_x_sats: economy.nominal_units_x_sats,
            sats_at_high: economy.sats_at_high,
            payout_sats: economy.payout_sats,
            low_liquidation_price: economy.low_liquidation_price,
            high_liquidation_price: economy.high_liquidation_price,
        };
        let curve = payout_curve(&terms, economy.start_price, 100);
        assert_eq!(serde_json::to_value(&curve).unwrap(), vector["curve"]);
    }
    for vector in list(&vectors("leverage")) {
        let x = float(&vector["x"]);
        assert_eq!(
            protection_to_low_multiplier(x),
            float(&vector["protection"])
        );
        assert_eq!(long_leverage_to_low_multiplier(x), float(&vector["long"]));
        assert_eq!(
            short_leverage_to_high_multiplier(x),
            float(&vector["short"])
        );
    }
}

#[test]
fn names_keys_and_digests_are_the_same() {
    let ids = vectors("seriesIds");
    let expected: Vec<String> = read(&ids);
    assert_eq!(list_series_ids(&["USD".into(), "EUR".into()]), expected);

    let oracles = public_oracles();
    let expected = vectors("oracles");
    assert_eq!(oracles.len(), list(&expected).len());
    for (ours, theirs) in oracles.iter().zip(list(&expected)) {
        let ours = serde_json::to_value(ours).unwrap();
        for (name, value) in ours.as_object().unwrap() {
            assert_eq!(value, &theirs[name], "{name} of {}", theirs["unitCode"]);
        }
    }

    let digest = funding_inputs_signing_digest(
        &address(3),
        Side::Long,
        &["aa:0".into(), "bb:12".into()],
        &address(2),
    );
    assert_eq!(
        hex::encode(digest),
        text(&vectors("fundingInputsDigestHex"))
    );

    let proof = vectors("proof");
    let digest: [u8; 32] = hex::decode(text(&proof["digestHex"]))
        .unwrap()
        .try_into()
        .unwrap();
    let coins = [(1, 700), (0, 546)].map(|(vout, satoshis)| Coin {
        txid: "09".repeat(32),
        vout,
        satoshis,
        locking_bytecode: locking(2),
    });
    let unsigned = build_proof(&coins, &digest, &locking(2)).unwrap();
    assert_eq!(
        unsigned.transaction.encode_hex(),
        text(&proof["transactionHex"])
    );

    let own = p2pkh_locking_bytecode(&hash160(
        &parse_public_key(&key(2).public_key_hex()).unwrap(),
    ));
    assert_eq!(address_to_locking_bytecode(&address(2)).unwrap(), own);
}
