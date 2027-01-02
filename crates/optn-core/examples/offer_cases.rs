// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Ways to spend an offer or a fee box, right and wrong ones, as JSON for the
//! test that runs them in the BCH 2026 VM (`packages/core/src/offers.test.ts`).
//! The core builds the right ones, so the test judges what the server really sends.
//! `npm run build:cases` writes the file.

use optn_core::address::p2pkh_address;
use optn_core::crypto::{sha256, Key};
use optn_core::draft::{Holding, WalletCoin};
use optn_core::fee_box::{FeeBox, LEAST_SHARED, MAX_COINS};
use optn_core::fees::FeeConfig;
use optn_core::offer::{
    build_fill, build_offer_cancel, build_offer_funding, build_offer_refund, fixed_cost_satoshis,
    legs_for_take, sign_coins, sign_offer_cancel, Coin, FillLeg, FillPlan, FillRequest, OfferCoin,
    OfferShape, OfferTerms, Party, Unsigned,
};
use optn_core::option::{build_offers, OptionCoin, OptionTerms, PUT_SATOSHIS};
use optn_core::oracle::SignedPrice;
use optn_core::script::{push_data, read_pushes};
use optn_core::series::Side;
use optn_core::tx::{Assets, TokenAmount, TxOutput, SIGHASH_ALL_FORKID};
use serde_json::{json, Value};

const T0: i64 = 1_800_000_000;
const PRICE: i64 = 17_985;
const ORACLE: u8 = 7;
const MAKER: u8 = 11;
const OTHER_MAKER: u8 = 12;
const TAKER: u8 = 13;
/// Positions of a fill's arguments in the unlocking script.
const LOTS: usize = 0;
const HASH: usize = 1;
const KEY: usize = 2;
const SIGNATURE: usize = 3;
const MESSAGE: usize = 4;
const SCRIPT: usize = 6;

fn main() {
    let mut cases = Cases {
        contract: "offer",
        all: Vec::new(),
    };
    fills(&mut cases);
    fills_that_take_too_much(&mut cases);
    fills_with_wrong_arguments(&mut cases);
    fills_in_the_wrong_place(&mut cases);
    cancels(&mut cases);
    refunds(&mut cases);
    renewed_options(&mut cases);
    cases.contract = "fee_box";
    fee_boxes(&mut cases);
    println!("{}", Value::Array(cases.all));
}

struct Cases {
    /// The one whose checks the next cases are about.
    contract: &'static str,
    all: Vec<Value>,
}

impl Cases {
    fn add(&mut self, name: &str, unsigned: &Unsigned, input: Option<usize>, expected: &str) {
        let source = |source: &TxOutput| {
            let (Assets { satoshis, token }, locking) = source.contents().unwrap();
            json!({
                "satoshis": satoshis.to_string(),
                "token": token,
                "lockingBytecodeHex": hex::encode(locking),
            })
        };
        self.all.push(json!({
            "contract": self.contract,
            "name": name,
            "transactionHex": unsigned.transaction.encode_hex(),
            "sources": unsigned.sources.iter().map(source).collect::<Vec<_>>(),
            "input": input,
            "expected": expected,
        }));
    }

    /// A whole transaction that every node relays.
    fn valid(&mut self, name: &str, unsigned: &Unsigned) {
        self.add(name, unsigned, None, "ok");
    }

    /// The script of an input says `expected`: `ok`, or the check that fails.
    fn input(&mut self, name: &str, unsigned: &Unsigned, index: usize, expected: &str) {
        self.add(name, unsigned, Some(index), expected);
    }
}

fn key(byte: u8) -> Key {
    Key::from_secret(&[byte; 32]).unwrap()
}

fn message(timestamp: i64, price: i64) -> Vec<u8> {
    let mut message = Vec::new();
    for value in [timestamp, 1_234, 1_200, price] {
        message.extend_from_slice(&(value as i32).to_le_bytes());
    }
    message
}

fn signed_by(signer: u8, message: &[u8]) -> SignedPrice {
    SignedPrice {
        message_hex: hex::encode(message),
        signature_hex: hex::encode(key(signer).sign_schnorr(&sha256(message))),
    }
}

fn price_at(timestamp: i64, price: i64) -> SignedPrice {
    signed_by(ORACLE, &message(timestamp, price))
}

fn terms(side: Side) -> OfferTerms {
    OfferTerms {
        owner_pubkey: key(MAKER).public_key_hex(),
        side,
        shape: OfferShape {
            oracle_public_key: key(ORACLE).public_key_hex(),
            nominal_units_per_lot: 1_000,
            low_liquidation_bps: 5_000,
            high_liquidation_bps: 100_000,
            is_simple_hedge: true,
            duration_in_seconds: 604_800,
        },
        limit_premium_bps: 25,
        fee_bps: if side == Side::Short { 60 } else { 0 },
        fixed_cost_satoshis: fixed_cost_satoshis(side),
        min_start_price: 17_000,
        max_start_price: 19_000,
        valid_from: T0,
        valid_until: T0 + 86_400,
        refund_time: T0 + 90_000,
        min_fill_lots: 2,
        lots: 10,
    }
}

/// The coin of an offer, with `extra` satoshis more than it needs.
fn coin_of(terms: &OfferTerms, extra: i64) -> OfferCoin {
    let byte = if terms.side == Side::Short {
        0xaa
    } else {
        0xbb
    };
    OfferCoin {
        txid: hex::encode([byte; 32]),
        vout: 0,
        satoshis: terms.required_satoshis() as i64 + extra,
    }
}

fn taker_coins(count: u32) -> Vec<Coin> {
    let coin = |vout| Coin {
        txid: hex::encode([0xee; 32]),
        vout,
        satoshis: 1_000_000_000,
        locking_bytecode: key(TAKER).p2pkh_locking_bytecode(),
    };
    (0..count).map(coin).collect()
}

fn fee_output(satoshis: i64) -> TxOutput {
    let address = optn_core::script::p2pkh_locking_bytecode(&[0x99; 20]);
    TxOutput::new(satoshis, address).unwrap()
}

/// A taker fills `lots` of an offer and brings `coins`.
fn take(
    (terms, coin): (&OfferTerms, &OfferCoin),
    start: &SignedPrice,
    lots: i64,
    coins: &[Coin],
) -> FillPlan {
    let taker = FillLeg::Coins {
        party: Party::from_public_key(&key(TAKER).public_key_hex()).unwrap(),
        coins,
        change_locking_bytecode: key(TAKER).p2pkh_locking_bytecode(),
    };
    let (short, long) = legs_for_take(terms, coin, taker);
    build_fill(FillRequest {
        shape: &terms.shape,
        short,
        long,
        start,
        lots,
        premium_bps: terms.limit_premium_bps,
        fee_outputs: vec![fee_output(5_000)],
    })
    .unwrap()
}

/// The same with an ordinary price and one coin.
fn simple_take(terms: &OfferTerms, lots: i64) -> Unsigned {
    let start = price_at(T0 + 60, PRICE);
    let coin = coin_of(terms, 50_000);
    take((terms, &coin), &start, lots, &taker_coins(1)).unsigned
}

fn signed(unsigned: &Unsigned, coins: &[Coin]) -> Unsigned {
    with(unsigned, |unsigned| {
        sign_coins(&mut unsigned.transaction, coins, &key(TAKER)).unwrap()
    })
}

fn with(unsigned: &Unsigned, edit: impl FnOnce(&mut Unsigned)) -> Unsigned {
    let mut unsigned = unsigned.clone();
    edit(&mut unsigned);
    unsigned
}

fn with_output(unsigned: &Unsigned, index: usize, edit: impl FnOnce(&mut TxOutput)) -> Unsigned {
    with(unsigned, |unsigned| {
        edit(&mut unsigned.transaction.outputs[index])
    })
}

fn with_arguments(unsigned: &Unsigned, arguments: &[(usize, Vec<u8>)]) -> Unsigned {
    with(unsigned, |unsigned| {
        let script = &mut unsigned.transaction.inputs[0].unlocking_bytecode;
        let mut pushes = read_pushes(script).unwrap();
        for (index, argument) in arguments {
            pushes[*index].clone_from(argument);
        }
        script.clear();
        for push in &pushes {
            push_data(script, push);
        }
    })
}

fn with_price(unsigned: &Unsigned, price: &SignedPrice) -> Unsigned {
    let bytes = |text: &str| hex::decode(text).unwrap();
    let arguments = [
        (SIGNATURE, bytes(&price.signature_hex)),
        (MESSAGE, bytes(&price.message_hex)),
    ];
    with_arguments(unsigned, &arguments)
}

fn token(output: &mut TxOutput) {
    let assets = Assets {
        satoshis: output.value as i64,
        token: Some(TokenAmount {
            category: "05".repeat(32),
            amount: 1,
        }),
    };
    *output = TxOutput::holding(&assets, &output.locking_field).unwrap();
}

fn fills(cases: &mut Cases) {
    let start = price_at(T0 + 60, PRICE);
    for side in [Side::Short, Side::Long] {
        let terms = terms(side);
        let coin = coin_of(&terms, 0);
        for count in [1, 3] {
            let coins = taker_coins(count);
            let plan = take((&terms, &coin), &start, terms.lots, &coins);
            let name = format!("a {} offer, taken with {count} coin(s)", side.as_str());
            cases.valid(&name, &signed(&plan.unsigned, &coins));
        }
    }

    // Two offers need nobody's signature, and the larger one stays open with what is left.
    let short = OfferTerms {
        limit_premium_bps: 40,
        lots: 6,
        ..terms(Side::Short)
    };
    let long = OfferTerms {
        owner_pubkey: key(OTHER_MAKER).public_key_hex(),
        limit_premium_bps: 10,
        lots: 9,
        ..terms(Side::Long)
    };
    let plan = build_fill(FillRequest {
        shape: &short.shape,
        short: FillLeg::Offer {
            terms: &short,
            coin: &coin_of(&short, 0),
        },
        long: FillLeg::Offer {
            terms: &long,
            coin: &coin_of(&long, 0),
        },
        start: &start,
        lots: 6,
        premium_bps: 25,
        fee_outputs: vec![fee_output(5_000)],
    })
    .unwrap();
    assert_eq!(plan.long_remainder.as_ref().unwrap().terms.lots, 3);
    assert!(plan.short_remainder.is_none());
    cases.valid("two offers that nobody signs for", &plan.unsigned);

    // In the smallest steps, at the lowest price, and with fillers who keep all they may.
    let terms = OfferTerms {
        limit_premium_bps: -50,
        min_fill_lots: 3,
        ..terms(Side::Long)
    };
    let funding = build_offer_funding(
        &terms,
        &taker_coins(1),
        &terms.owner_locking_bytecode().unwrap(),
        None,
    )
    .unwrap();
    cases.valid("a new offer", &signed(&funding.unsigned, &taker_coins(1)));
    let lowest = price_at(T0 + 120, terms.min_start_price);
    let mut left = terms.clone();
    let mut coin = OfferCoin {
        satoshis: funding.satoshis,
        ..coin_of(&terms, 0)
    };
    for lots in [3, 3, 4] {
        let coins = taker_coins(1);
        let plan = take((&left, &coin), &lowest, lots, &coins);
        let name = format!("{lots} of the last {} lots", left.lots);
        cases.valid(&name, &signed(&plan.unsigned, &coins));
        let rest = coin.satoshis - left.spend_limit(terms.min_start_price, lots) as i64;
        let greedy = with_output(&plan.unsigned, 2, |change| change.value = rest as u64);
        cases.input(&format!("{name}, at its limit"), &greedy, 1, "ok");
        coin = OfferCoin {
            vout: 2,
            satoshis: rest,
            ..coin
        };
        left.lots -= lots;
    }
    assert!(left.lots == 0 && coin.satoshis >= 0);

    for (low, high, is_simple_hedge) in [
        (5_000, 20_000, false),
        (7_500, 100_000, false),
        (5_000, 100_000, true),
    ] {
        for (price, limit_premium_bps) in [
            (17_000, -120),
            (17_001, -1),
            (18_999, 0),
            (19_000, 1),
            (17_000, 16),
            (19_000, 17),
            (18_999, 300),
        ] {
            for side in [Side::Short, Side::Long] {
                let mut terms = self::terms(side);
                terms.shape.low_liquidation_bps = low;
                terms.shape.high_liquidation_bps = high;
                terms.shape.is_simple_hedge = is_simple_hedge;
                terms.limit_premium_bps = limit_premium_bps;
                let coin = coin_of(&terms, 0);
                let start = price_at(T0, price);
                let plan = take((&terms, &coin), &start, 10, &taker_coins(1));
                let name = format!(
                    "{} from {low} to {high}, simple {is_simple_hedge}, at {price} for {limit_premium_bps} bps",
                    side.as_str()
                );
                let input = usize::from(side == Side::Long);
                cases.input(&name, &plan.unsigned, input, "ok");
            }
        }
    }
}

fn fills_that_take_too_much(cases: &mut Cases) {
    let terms = terms(Side::Short);
    let whole = simple_take(&terms, 10);
    let part = simple_take(&terms, 4);

    // Contract: output 0. Change or what is left of the offer: output 1.
    let held = whole.sources[0].value;
    let least = |lots| held - terms.spend_limit(PRICE, lots) as u64;
    for (name, plan, index, value, expected) in [
        ("the least change", &whole, 1, least(10), "ok"),
        (
            "a sat less change",
            &whole,
            1,
            least(10) - 1,
            "change amount",
        ),
        ("the least left over", &part, 1, least(4), "ok"),
        (
            "a sat less left over",
            &part,
            1,
            least(4) - 1,
            "remainder amount",
        ),
        (
            "a sat less in the contract",
            &whole,
            0,
            whole.transaction.outputs[0].value - 1,
            "contract amount",
        ),
        (
            "a sat more in the contract",
            &whole,
            0,
            whole.transaction.outputs[0].value + 1,
            "contract amount",
        ),
    ] {
        let edited = with_output(plan, index, |output| output.value = value);
        cases.input(name, &edited, 0, expected);
    }

    let owner = terms.owner_locking_bytecode().unwrap();
    let mut other_contract = whole.transaction.outputs[0].locking_field.clone();
    other_contract[34] ^= 0x0f;
    let rest_of = |edit: fn(&mut OfferTerms)| {
        let mut rest = OfferTerms {
            lots: 6,
            ..terms.clone()
        };
        edit(&mut rest);
        rest.locking_bytecode().unwrap()
    };
    let stranger = fee_output(0).locking_field;
    for (name, plan, index, script, expected) in [
        (
            "change to somebody else",
            &whole,
            1,
            stranger,
            "change address",
        ),
        (
            "another contract",
            &whole,
            0,
            other_contract,
            "contract terms",
        ),
        ("no contract", &whole, 0, owner.clone(), "contract terms"),
        ("the rest of the offer", &part, 1, rest_of(|_| ()), "ok"),
        (
            "one lot less left",
            &part,
            1,
            rest_of(|rest| rest.lots = 5),
            "remainder terms",
        ),
        (
            "one lot more left",
            &part,
            1,
            rest_of(|rest| rest.lots = 7),
            "remainder terms",
        ),
        (
            "a rest for a higher premium",
            &part,
            1,
            rest_of(|rest| rest.limit_premium_bps = 26),
            "remainder terms",
        ),
        (
            "a rest that somebody else owns",
            &part,
            1,
            rest_of(|rest| rest.owner_pubkey = key(TAKER).public_key_hex()),
            "remainder terms",
        ),
        (
            "a rest that is paid out",
            &part,
            1,
            owner,
            "remainder terms",
        ),
    ] {
        let edited = with_output(plan, index, |output| output.locking_field = script);
        cases.input(name, &edited, 0, expected);
    }

    for (name, plan, index, expected) in [
        (
            "a token in the contract",
            &whole,
            0,
            "contract carries a token",
        ),
        ("a token in the change", &whole, 1, "change carries a token"),
        (
            "a token in what is left",
            &part,
            1,
            "remainder carries a token",
        ),
    ] {
        cases.input(name, &with_output(plan, index, token), 0, expected);
    }

    let without = with(&whole, |fill| fill.transaction.outputs.truncate(1));
    let no_output = "Program attempted to read from an invalid transaction output index. \
        Transaction output count: 1; requested index: 1.";
    cases.input("no output for the change", &without, 0, no_output);
    for (owed, expected) in [(0, "ok"), (545, "ok"), (546, "change address")] {
        let kept = with(&whole, |fill| {
            fill.transaction.outputs[1] = fee_output(1_000);
            fill.sources[0].value = terms.spend_limit(PRICE, 10) as u64 + owed;
        });
        cases.input(&format!("{owed} sats of change kept"), &kept, 0, expected);
    }
}

fn fills_with_wrong_arguments(cases: &mut Cases) {
    let terms = terms(Side::Short);
    let whole = simple_take(&terms, 10);
    let taker = Party::from_public_key(&key(TAKER).public_key_hex()).unwrap();
    let other = Party::from_public_key(&key(OTHER_MAKER).public_key_hex()).unwrap();
    let hash = taker.public_key_hash.to_vec();
    let public_key = taker.public_key.to_vec();
    let longer = |bytes: &[u8]| [bytes, &[0]].concat();
    for (name, arguments, expected) in [
        ("the arguments of the core", vec![], "ok"),
        (
            "somebody else as the taker",
            vec![
                (HASH, other.public_key_hash.to_vec()),
                (KEY, other.public_key.to_vec()),
            ],
            "contract terms",
        ),
        ("one lot fewer", vec![(LOTS, vec![9])], "contract terms"),
        ("one lot more", vec![(LOTS, vec![11])], "contract terms"),
        (
            "a longer hash",
            vec![(HASH, longer(&hash))],
            "counterparty hash length",
        ),
        (
            "a shorter hash",
            vec![(HASH, hash[1..].to_vec())],
            "counterparty hash length",
        ),
        (
            "a longer key",
            vec![(KEY, longer(&public_key))],
            "counterparty key length",
        ),
        (
            "a shorter key",
            vec![(KEY, public_key[1..].to_vec())],
            "counterparty key length",
        ),
        (
            "no signature of the oracle",
            vec![(SIGNATURE, vec![])],
            "oracle signature",
        ),
    ] {
        cases.input(name, &with_arguments(&whole, &arguments), 0, expected);
    }

    let usual = message(T0 + 60, PRICE);
    let numbered = |sequence: i32| {
        let mut message = usual.clone();
        message[8..12].copy_from_slice(&sequence.to_le_bytes());
        signed_by(ORACLE, &message)
    };
    for (name, price, expected) in [
        (
            "a price of a second later",
            price_at(T0 + 61, PRICE),
            "contract terms",
        ),
        (
            "a price of a cent more",
            price_at(T0 + 60, PRICE + 1),
            "contract terms",
        ),
        (
            "a price the taker signed",
            signed_by(TAKER, &usual),
            "oracle signature",
        ),
        (
            "a longer message",
            signed_by(ORACLE, &longer(&usual)),
            "message length",
        ),
        ("message number 0", numbered(0), "not a price message"),
        ("message number -1", numbered(-1), "not a price message"),
        ("message number -5", numbered(-5), "not a price message"),
    ] {
        cases.input(name, &with_price(&whole, &price), 0, expected);
    }

    // The core refuses to build these, so they are built for an offer that accepts more.
    let strict = |plan: Unsigned| {
        let script = terms.redeem_script().unwrap();
        with(&with_arguments(&plan, &[(SCRIPT, script)]), |fill| {
            fill.sources[0].locking_field = terms.locking_bytecode().unwrap();
        })
    };
    let (from, until) = (terms.valid_from, terms.valid_until);
    let (lowest, highest) = (terms.min_start_price, terms.max_start_price);
    for (name, timestamp, price, expected) in [
        ("the first second", from, PRICE, "ok"),
        ("a second too early", from - 1, PRICE, "message too early"),
        ("the last second", until, PRICE, "ok"),
        ("a second too late", until + 1, PRICE, "message too late"),
        ("the lowest price", from, lowest, "ok"),
        ("a cent too low", from, lowest - 1, "price below range"),
        ("the highest price", from, highest, "ok"),
        ("a cent too high", from, highest + 1, "price above range"),
    ] {
        let loose = OfferTerms {
            valid_from: from - 1,
            valid_until: until + 1,
            min_start_price: lowest - 1,
            max_start_price: highest + 1,
            ..terms.clone()
        };
        let coin = coin_of(&loose, 50_000);
        let start = price_at(timestamp, price);
        let plan = take((&loose, &coin), &start, 10, &taker_coins(1));
        cases.input(name, &strict(plan.unsigned), 0, expected);
    }
    for (lots, expected) in [
        (1, "fill too small"),
        (2, "ok"),
        (9, "ok"),
        (10, "ok"),
        (11, "fill too large"),
    ] {
        let loose = OfferTerms {
            min_fill_lots: 1,
            lots: 50,
            ..terms.clone()
        };
        let mut plan = strict(simple_take(&loose, lots));
        plan.transaction.outputs[1].locking_field = if lots < terms.lots {
            let rest = OfferTerms {
                lots: terms.lots - lots,
                ..terms.clone()
            };
            rest.locking_bytecode().unwrap()
        } else {
            terms.owner_locking_bytecode().unwrap()
        };
        cases.input(&format!("{lots} of 10 lots"), &plan, 0, expected);
    }
}

/// An offer looks at one input and one output, so one change output can never
/// serve two offers.
fn fills_in_the_wrong_place(cases: &mut Cases) {
    let index = "offer input index";
    for (side, place) in [(Side::Short, 1), (Side::Long, 0)] {
        let moved = with(&simple_take(&terms(side), 10), |fill| {
            fill.transaction.inputs.swap(0, 1);
            fill.sources.swap(0, 1);
        });
        let name = format!("a {} offer in input {place}", side.as_str());
        cases.input(&name, &moved, place, index);
    }
    let twins = with(&simple_take(&terms(Side::Short), 10), |fill| {
        let mut twin = fill.transaction.inputs[0].clone();
        twin.prev_vout = 9;
        fill.transaction.inputs.push(twin);
        fill.sources.push(fill.sources[0].clone());
    });
    cases.input("the first of two equal offers", &twins, 0, "ok");
    cases.input("the second of two equal offers", &twins, 2, index);
}

fn cancels(cases: &mut Cases) {
    let terms = terms(Side::Short);
    let unsigned = build_offer_cancel(&terms, &coin_of(&terms, 0)).unwrap();
    let script = terms.redeem_script().unwrap();
    let signed_with = |signature: &[u8]| Unsigned {
        transaction: sign_offer_cancel(&unsigned, &terms, signature).unwrap(),
        sources: unsigned.sources.clone(),
    };
    let by = |signer: u8| {
        let (transaction, sources) = (&unsigned.transaction, &unsigned.sources);
        let digest = transaction.sighash(0, &script, sources, SIGHASH_ALL_FORKID);
        let signature = key(signer).sign_schnorr(&digest.unwrap());
        signed_with(&[&signature[..], &[SIGHASH_ALL_FORKID]].concat())
    };
    cases.valid("cancelled by its owner", &by(MAKER));
    cases.input(
        "cancelled by somebody else",
        &by(TAKER),
        0,
        "owner signature",
    );
    cases.input(
        "cancelled by nobody",
        &signed_with(&[]),
        0,
        "owner signature",
    );
}

fn refunds(cases: &mut Cases) {
    let terms = terms(Side::Short);
    let refund = build_offer_refund(&terms, &coin_of(&terms, 0)).unwrap();
    cases.valid("sent home when its time is over", &refund);

    let end = terms.refund_time as u32;
    let final_input = 0xffff_ffff;
    let locked = 0xffff_fffe;
    for (name, locktime, sequence, expected) in [
        ("a second too early", end - 1, locked, "not refundable yet"),
        ("a second later", end + 1, locked, "ok"),
        ("without a locktime", end, final_input, "not refundable yet"),
        (
            "at a block height",
            499_999_999,
            locked,
            "not refundable yet",
        ),
    ] {
        let edited = with(&refund, |refund| {
            refund.transaction.locktime = locktime;
            refund.transaction.inputs[0].sequence = sequence;
        });
        cases.input(&format!("sent home {name}"), &edited, 0, expected);
    }

    let held = refund.sources[0].value;
    for (fee, expected) in [(2_500, "ok"), (2_501, "refund amount")] {
        let edited = with_output(&refund, 0, |output| output.value = held - fee);
        cases.input(&format!("sent home for {fee} sats"), &edited, 0, expected);
    }
    let elsewhere = with_output(&refund, 0, |output| {
        output.locking_field = fee_output(0).locking_field;
    });
    cases.input("sent to somebody else", &elsewhere, 0, "refund address");
    let with_token = with_output(&refund, 0, token);
    cases.input(
        "sent home with a token",
        &with_token,
        0,
        "refund carries a token",
    );
    let two = with(&refund, |refund| {
        let mut twin = refund.transaction.inputs[0].clone();
        twin.prev_vout = 1;
        refund.transaction.inputs.push(twin);
        refund.sources.push(refund.sources[0].clone());
    });
    cases.input("two sent home at once", &two, 0, "refund must be alone");
}

/// Options that take the place of others, signed by the core: no wallet has a
/// part in that, only a bot.
fn renewed_options(cases: &mut Cases) {
    let writer = key(MAKER);
    let category = "ab".repeat(32);
    let dollars = |satoshis, amount| Assets {
        satoshis,
        token: Some(TokenAmount {
            category: category.clone(),
            amount,
        }),
    };
    let sats = |satoshis| Assets {
        satoshis,
        token: None,
    };
    let coin = |n: u8, assets| Holding {
        txid: hex::encode([n; 32]),
        vout: 0,
        assets,
    };
    let own = |n, assets| WalletCoin {
        public_key: writer.public_key_hex(),
        coin: coin(n, assets),
    };
    let wallet = [own(1, sats(5_000_000)), own(2, dollars(1_000, 2_500))];
    for name in ["calls", "puts"] {
        let option = |amount, premium_satoshis| {
            let (strike, collateral) = match name {
                "calls" => (dollars(1_000, amount), sats(1_000_000)),
                _ => (sats(1_000_000), dollars(PUT_SATOSHIS, amount)),
            };
            let terms = OptionTerms {
                writer_pubkey: writer.public_key_hex(),
                premium_satoshis,
                offer_end: T0 + 3_600,
                expiry: T0 + 86_400,
                strike,
                fee: None,
                early: None,
            };
            (terms, collateral)
        };
        let old = [(3, 1_800, 40_000), (4, 1_750, 30_000)].map(|(n, amount, premium)| {
            let (terms, collateral) = option(amount, premium);
            let coin = coin(n, collateral);
            OptionCoin { terms, coin }
        });
        let (terms, collateral) = option(1_850, 45_000);
        for (lots, what) in [(3, "more"), (1, "fewer")] {
            let draft = build_offers(&terms, &collateral, lots, &old, &wallet).unwrap();
            let sources = draft.unsigned.sources.clone();
            let transaction = draft.sign(&writer).unwrap();
            let renewed = Unsigned {
                transaction,
                sources,
            };
            cases.valid(&format!("{what} {name} in the place of old ones"), &renewed);
        }
    }
}

/// The fees of options on their way to the recipients. Nobody signs any of it.
fn fee_boxes(cases: &mut Cases) {
    let shared = |recipients: u8, held: &[i64]| {
        let mut config = FeeConfig::default();
        for n in 1..=recipients {
            config.add_recipient(format!("{n}"), p2pkh_address("bchtest", &[n; 20]));
        }
        let coins = held.iter().zip(0..).map(|(&satoshis, vout)| Holding {
            txid: "ab".repeat(32),
            vout,
            assets: Assets {
                satoshis,
                token: None,
            },
        });
        let coins: Vec<_> = coins.collect();
        FeeBox::of(&config).unwrap().share(&coins).unwrap()
    };
    for recipients in 1..=3 {
        for coins in [1, 3, MAX_COINS] {
            let name = format!("{coins} fee(s) shared between {recipients}");
            cases.valid(&name, &shared(recipients, &vec![LEAST_SHARED; coins]));
        }
    }

    let two = shared(2, &[60_000, 40_000]);
    let with_values = |values: [u64; 2]| {
        with(&two, |two| {
            for (output, value) in two.transaction.outputs.iter_mut().zip(values) {
                output.value = value;
            }
        })
    };
    // 600 of the 100,000 sats are for the miner.
    for (name, values, expected) in [
        ("the least for each", [49_700, 49_700], "ok"),
        ("less for the first", [49_699, 49_701], "share value"),
        ("less for the second", [49_701, 49_699], "share value"),
    ] {
        cases.input(name, &with_values(values), 0, expected);
    }
    cases.input("the second coin of a box", &two, 1, "ok");
    let swapped = with(&two, |two| two.transaction.outputs.swap(0, 1));
    cases.input("recipients in another order", &swapped, 0, "recipients");
    for index in [0, 1] {
        let elsewhere = with_output(&two, index, |output| {
            output.locking_field = fee_output(0).locking_field;
        });
        let name = format!("share {index} for somebody else");
        cases.input(&name, &elsewhere, 0, "recipients");
    }
    for index in [0, 1] {
        let hidden = with_output(&two, index, token);
        let name = format!("share {index} with a token on it");
        cases.input(&name, &hidden, 0, "share carries a token");
    }
    let more = with(&with_values([49_700, 49_700]), |two| {
        two.transaction.outputs.push(fee_output(546));
    });
    cases.input("one more output", &more, 0, "ok");
    let token_apart = with(&more, |more| token(&mut more.transaction.outputs[2]));
    cases.input("a token on one more output", &token_apart, 0, "ok");

    // A third coin. 200 sats more are for the miner.
    let with_third = |third: TxOutput, shares: [u64; 2]| {
        with(&with_values(shares), |two| {
            let mut input = two.transaction.inputs[0].clone();
            input.prev_txid = [0xdd; 32];
            two.transaction.inputs.push(input);
            two.sources.push(third);
        })
    };
    let of_box = |value| TxOutput {
        value,
        ..two.sources[0].clone()
    };
    for (name, third, share, expected) in [
        ("a third coin is shared", of_box(10_000), 54_600, "ok"),
        (
            "a third coin that is not",
            of_box(10_000),
            54_599,
            "share value",
        ),
        ("a coin that holds its miner fee", of_box(200), 49_700, "ok"),
        (
            "a coin below its miner fee",
            of_box(199),
            49_700,
            "input below its miner fee",
        ),
        // Another contract could count a share as what it owes to a recipient.
        (
            "a coin of somebody else, shared",
            fee_output(10_000),
            54_600,
            "foreign input",
        ),
    ] {
        cases.input(name, &with_third(third, [share; 2]), 0, expected);
    }

    let least = shared(2, &[LEAST_SHARED - 1_000, 1_000]);
    cases.input("the least that is shared", &least, 0, "ok");
    let too_little = with(&least, |least| least.sources[1].value -= 1);
    cases.input("one satoshi less", &too_little, 0, "too little to share");

    let behind = with(&two, |two| {
        let mut other = two.transaction.inputs[0].clone();
        other.prev_txid = [0xdd; 32];
        two.transaction.inputs.insert(0, other);
        two.sources.insert(0, fee_output(5_000));
    });
    for index in [1, 2] {
        let name = format!("a coin of somebody else in front of input {index}");
        cases.input(&name, &behind, index, "first input");
    }
}
