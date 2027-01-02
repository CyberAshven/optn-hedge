// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! The way out before the end of an option (`contracts/market_hedge.cash`).

use super::tests::*;
use super::*;
use crate::anyhedge::tests::key;

/// The right to buy one BCH for 600 dollars. An early auction pays the writer 594.
fn hedge() -> (OptionTerms, Assets) {
    let (terms, collateral) = call();
    let early = Some(EarlyEnd {
        tokens: 59_400,
        watch_pubkey: Some(key(5).public_key_hex()),
        running: 0,
    });
    (OptionTerms { early, ..terms }, collateral)
}

fn with_auction(tokens: i64) -> OptionTerms {
    hedge().0.with_auction(tokens).unwrap()
}

#[test]
fn an_announcement_says_how_an_option_can_end_early() {
    let (terms, _) = hedge();
    let mut alone = terms.clone();
    alone.early.as_mut().unwrap().watch_pubkey = None;
    alone.fee = Some(fee(15_000));
    for terms in [&terms, &alone] {
        let script = terms.announcement().unwrap();
        assert_eq!(decode_announcement(&script).as_ref(), Some(terms));
        assert_eq!(script.len(), 1 + 5 + 2 + HEDGE_ANNOUNCEMENT_BYTES);
        // More than nodes relay in an `OP_RETURN` would never arrive.
        assert!(script.len() <= 223);
        assert_eq!(decode_announcement(&script[..script.len() - 1]), None);
        assert_eq!(decode_announcement(&[&script[..], &[0]].concat()), None);
        let mut other = script.clone();
        other[2] ^= 1;
        assert_eq!(decode_announcement(&other), None);
        // Half a key is none, and zero tokens are no strike.
        let mut wrong = script.clone();
        wrong[8 + 145] ^= 0xff;
        assert_eq!(decode_announcement(&wrong), None);
        let mut wrong = script;
        wrong[8 + 137..8 + 145].fill(0);
        assert_eq!(decode_announcement(&wrong), None);
    }
    // The other kind has its own tag, and nobody reads the one for the other.
    let (ordinary, _) = call();
    let script = ordinary.announcement().unwrap();
    assert_eq!(decode_announcement(&script), Some(ordinary));
    assert!(with_auction(59_400).announcement().is_err());
}

#[test]
fn an_early_end_has_limits_on_both_sides() {
    let with = |change: &dyn Fn(&mut EarlyEnd)| {
        let (mut terms, _) = hedge();
        change(terms.early.as_mut().unwrap());
        terms.validate().is_ok()
    };
    for (tokens, is_valid) in [(0, false), (1, true), (60_000, true), (60_001, false)] {
        assert_eq!(with(&|early| early.tokens = tokens), is_valid, "{tokens}");
    }
    for (running, is_valid) in [(-1, false), (0, true), (59_400, true), (59_401, false)] {
        assert_eq!(with(&|early| early.running = running), is_valid);
    }
    assert!(with(&|early| early.watch_pubkey = None));
    for wrong in [
        String::new(),
        "02".into(),
        key(5).public_key_hex().to_uppercase(),
    ] {
        assert!(!with(&|early| early.watch_pubkey = Some(wrong.clone())));
    }
    // Only the right to buy BCH has one.
    let (early, (right_to_sell, _)) = (hedge().0.early, put());
    let wrong = OptionTerms {
        early,
        ..right_to_sell
    };
    assert!(wrong.validate().is_err());

    let (terms, _) = hedge();
    for (satoshis, is_valid) in [(EARLY_MIN_SATOSHIS - 1, false), (EARLY_MIN_SATOSHIS, true)] {
        assert_eq!(terms.check_collateral(&sats(satoshis)).is_ok(), is_valid);
    }
}

#[test]
fn the_state_is_in_the_first_two_pushes_of_the_script() {
    let (terms, _) = hedge();
    let holder = key(3).public_key_hex();
    let offer = terms.redeem_script(None).unwrap();
    let rest = terms.redeem_script(Some(&holder)).unwrap();
    let running = with_auction(59_400).redeem_script(Some(&holder)).unwrap();
    assert_eq!(offer[..10], [&[0, 8][..], &[0; 8]].concat());
    assert_eq!(
        rest[..35],
        [&[33][..], &key_bytes(&holder).unwrap(), &[8]].concat()
    );
    // This is how the covenant makes one out of the other.
    assert_eq!(rest[34..], offer[1..]);
    assert_eq!(running[..35], rest[..35]);
    assert_eq!(running[35..43], 59_400i64.to_le_bytes());
    assert_eq!(running[43..], rest[43..]);
    // An offer is never in an auction.
    assert!(with_auction(59_400).redeem_script(None).is_err());
}

#[test]
fn the_writer_starts_at_any_strike_and_the_watch_key_at_one() {
    let (terms, collateral) = hedge();
    let holder = key(3).public_key_hex();
    let held = holding(9, collateral.clone());
    let [writer, watch, other] = [2, 5, 4].map(|n| key(n).public_key_hex());
    let start = |terms: &OptionTerms, tokens, signer: &str| {
        let wallet = [2, 5, 4, 3].map(|n| coin(n, n, sats(50_000)));
        let mut own = wallet.iter().filter(|coin| coin.public_key == signer);
        let own = own.next().cloned().unwrap();
        build_start(terms, &holder, &held, tokens, signer, &[own])
    };
    for (tokens, signer, is_valid) in [
        (0, &writer, false),
        (1, &writer, true),
        (59_400, &writer, true),
        (59_401, &writer, false),
        (59_399, &watch, false),
        (59_400, &watch, true),
        (59_400, &other, false),
        (59_400, &holder, false),
    ] {
        let draft = start(&terms, tokens, signer);
        assert_eq!(draft.is_ok(), is_valid, "{tokens} by {signer}");
        let Ok(draft) = draft else { continue };
        check_balance(&draft);
        assert_eq!(draft.signers, [(0, signer.clone()), (1, signer.clone())]);
        let transaction = &draft.unsigned.transaction;
        assert_eq!(transaction.version, 2);
        // BIP68: a time, and 42 steps of 512 seconds.
        assert_eq!(transaction.inputs[0].sequence, 0x0040_002a);
        let spend = decode_spend(&transaction.inputs[0].unlocking_bytecode);
        assert_eq!(spend, Ok(OptionSpend::Start { tokens }));
        // All of the coin moves on, and whoever starts it pays the miners.
        let next = with_auction(tokens).locking_bytecode(Some(&holder));
        let fee = draft.unsigned.miner_fee() as i64;
        assert!((1_300..1_500).contains(&fee), "{fee}");
        let change = locking_bytecode_of_key(signer);
        assert_eq!(
            outputs(&draft),
            [
                (next.unwrap(), collateral.clone()),
                (change.unwrap(), sats(50_000 - fee))
            ]
        );
        // The signature stands in the place where a wallet and a bot put theirs.
        let signed = draft.sign(&key(if *signer == writer { 2 } else { 5 }));
        assert!(signed.is_ok());
    }
    // One at a time, and only where there is such a way out.
    assert!(start(&with_auction(59_400), 59_400, &writer).is_err());
    assert!(start(&call().0, 59_400, &writer).is_err());
    let mut unwatched = terms.clone();
    unwatched.early.as_mut().unwrap().watch_pubkey = None;
    assert!(start(&unwatched, 59_400, &watch).is_err());
    assert!(start(&unwatched, 59_400, &writer).is_ok());
    // Without a coin there is nothing to pay the miners with.
    let broke = build_start(&terms, &holder, &held, 59_400, &watch, &[]);
    let error = broke.unwrap_err().to_string();
    assert!(error.contains("not hold enough BCH"), "{error}");
}

#[test]
fn an_auction_is_over_before_the_option_ends() {
    let (terms, _) = hedge();
    // 64 steps for the auction and 8 for slow blocks, of 512 seconds each.
    let last = terms.expiry - 72 * 512;
    assert_eq!(terms.last_start(), last);
    assert!(terms.has_time_for_auction(last));
    assert!(!terms.has_time_for_auction(last + 1));
}

#[test]
fn a_failed_auction_goes_back_to_rest() {
    let (terms, collateral) = hedge();
    let holder = key(3).public_key_hex();
    let coin = holding(9, collateral.clone());
    let running = with_auction(50_000);
    let draft = build_resume(&running, &holder, &coin).unwrap();
    check_balance(&draft);
    assert!(draft.signers.is_empty());
    let transaction = &draft.unsigned.transaction;
    assert_eq!(transaction.inputs[0].sequence, 0x0040_0040);
    let spend = decode_spend(&transaction.inputs[0].unlocking_bytecode);
    assert_eq!(spend, Ok(OptionSpend::Resume));
    let fee = draft.unsigned.miner_fee() as i64;
    let resting = terms.locking_bytecode(Some(&holder)).unwrap();
    assert_eq!(
        outputs(&draft),
        [(resting, sats(collateral.satoshis - fee))]
    );
    assert!(build_resume(&terms, &holder, &coin).is_err());
    assert!(build_resume(&call().0, &holder, &coin).is_err());
}

#[test]
fn moving_on_never_costs_more_than_the_covenant_allows() {
    let holder = key(3).public_key_hex();
    let (terms, _) = hedge();
    let most = 21_000_000 * SATS_PER_BCH as i64;
    let largest = OptionTerms {
        premium_satoshis: most,
        offer_end: UINT31 - MIN_HOLD_SECONDS,
        expiry: UINT31,
        strike: tokens(i64::MAX),
        fee: Some(fee(most)),
        early: Some(EarlyEnd {
            tokens: i64::MAX,
            ..terms.early.clone().unwrap()
        }),
        ..terms
    };
    let coin = holding(
        9,
        Assets {
            satoshis: most,
            ..tokens(i64::MAX)
        },
    );
    let running = largest.with_auction(i64::MAX).unwrap();
    let drafts = [
        build_resume(&running, &holder, &coin),
        build_reclaim(&running, Some(&holder), &coin),
    ];
    for draft in drafts {
        let fee = draft.unwrap().unsigned.miner_fee();
        assert!((1_000..=MAX_MOVE_FEE.into()).contains(&fee), "{fee}");
    }
}

#[test]
fn the_share_in_an_early_auction_falls_with_the_age_of_the_coin() {
    let (terms, collateral) = (with_auction(59_400), hedge().1);
    let share = |age| terms.holder_share(&collateral, Clock::Age(age));
    // Two hours with everything. Then the eighth power of what is left of 112 steps, rounded up.
    for (age, expected) in [
        (0, 100_000_000),
        (HOLD_STEPS, 100_000_000),
        (HOLD_STEPS + 1, 93_076_416),
        (HOLD_STEPS + 28, 10_011_292),
        (EARLY_STEPS - 1, 1_002_260),
    ] {
        assert_eq!(share(age), Ok(sats(expected)), "{age}");
    }
    for outside in [-1, EARLY_STEPS] {
        let error = share(outside).unwrap_err().to_string();
        assert!(error.contains("age of an early auction"), "{error}");
    }
    // What the first one to settle can keep of what the holder is due.
    for age in 1..EARLY_STEPS {
        let [before, now] = [age - 1, age].map(|age| share(age).unwrap().satoshis);
        assert!(now <= before && (before - now) * 8 < before, "{age}");
    }
    // Without an auction there is nothing to be settled early.
    for resting in [hedge().0, call().0] {
        assert!(resting.holder_share(&collateral, Clock::Age(3)).is_err());
        let end = Clock::Time(resting.expiry);
        assert_eq!(
            resting.holder_share(&collateral, end),
            Ok(sats(100_000_000))
        );
    }
}

#[test]
fn whoever_settles_early_delivers_the_strike_of_the_auction() {
    let (holder, keeper) = (key(3).public_key_hex(), key(4).public_key_hex());
    let writer = key(2).p2pkh_locking_bytecode();
    let held = holding(9, hedge().1);
    let wallet = [coin(4, 1, tokens(60_000)), coin(4, 2, sats(100_000))];
    let running = with_auction(50_000);
    let settle = |terms: &OptionTerms, payout, clock| {
        build_settle(terms, &holder, &held, payout, clock, &wallet, &keeper)
    };
    let least = 10_011_292;
    let draft = settle(&running, least, Clock::Age(42)).unwrap();
    check_balance(&draft);
    let transaction = &draft.unsigned.transaction;
    assert_eq!(transaction.locktime, 0);
    assert_eq!(transaction.inputs[0].sequence, 0x0040_002a);
    let spend = decode_spend(&transaction.inputs[0].unlocking_bytecode);
    assert_eq!(spend, Ok(OptionSpend::SettleEarly));
    let paid = outputs(&draft);
    assert_eq!(paid[0], (writer.clone(), tokens(50_000)));
    assert_eq!(paid[1], (key(3).p2pkh_locking_bytecode(), sats(least)));
    assert!(settle(&running, least - 1, Clock::Age(42)).is_err());

    // After the end the whole strike is due, whether an auction is on or not.
    let end = Clock::Time(running.expiry);
    for terms in [&running, &hedge().0] {
        let draft = settle(terms, 100_000_000, end).unwrap();
        assert_eq!(outputs(&draft)[0], (writer.clone(), tokens(60_000)));
        let transaction = &draft.unsigned.transaction;
        assert_eq!(i64::from(transaction.locktime), running.expiry);
        let spend = decode_spend(&transaction.inputs[0].unlocking_bytecode);
        assert_eq!(spend, Ok(OptionSpend::Settle));
    }

    // The holder uses it for what the writer gets at that moment.
    for (terms, due) in [(running, 50_000), (hedge().0, 60_000)] {
        let coin = holding(9, hedge().1);
        let options = [OptionCoin { terms, coin }];
        let draft = build_exercise(&options, &keeper, &wallet).unwrap();
        check_balance(&draft);
        assert_eq!(paid_to(&draft, &writer), (1_000, due));
        let request = draft.request("What for").unwrap();
        assert!(request.contains("OptnMarketHedge"));
    }
}

#[test]
fn every_spend_is_read_from_its_input() {
    let (terms, collateral) = hedge();
    let holder = key(3).public_key_hex();
    let coin = holding(9, collateral);
    let wallet = [coin_of_buyer()];
    let offer = OptionCoin {
        terms: terms.clone(),
        coin: coin.clone(),
    };
    let taken = build_take(std::slice::from_ref(&offer), &wallet).unwrap();
    let spend_of = |draft: &Draft| {
        let inputs = &draft.unsigned.transaction.inputs;
        decode_spend(&inputs[0].unlocking_bytecode).unwrap()
    };
    let buyer_pubkey = holder.clone();
    assert_eq!(spend_of(&taken), OptionSpend::Take { buyer_pubkey });
    assert_eq!(
        outputs(&taken)[0].0,
        terms.locking_bytecode(Some(&holder)).unwrap()
    );
    let cancel = build_cancel(&terms, std::slice::from_ref(&coin)).unwrap();
    assert_eq!(spend_of(&cancel), OptionSpend::Cancel);
    let home = build_reclaim(&terms, Some(&holder), &coin).unwrap();
    assert_eq!(spend_of(&home), OptionSpend::Reclaim);
    for (selector, arguments) in [
        (4, vec![]),
        (5, vec![&[1][..]]),
        (6, vec![&[1][..]]),
        (7, vec![]),
    ] {
        let wrong = terms.unlocking(Some(&holder), selector, &arguments);
        assert!(decode_spend(&wrong.unwrap()).is_err(), "{selector}");
    }
    // The ordinary option knows none of the new ones.
    for (selector, arguments) in [(5, vec![&[1][..]; 3]), (6, vec![])] {
        let wrong = call().0.unlocking(Some(&holder), selector, &arguments);
        assert!(decode_spend(&wrong.unwrap()).is_err(), "{selector}");
    }
}

/// The script goes by what a push is worth and not by how it is written.
#[test]
fn a_zero_says_no_however_it_is_written() {
    let holder = key(3).public_key_hex();
    let read = |is_early: &[u8]| {
        let unlocking = with_auction(59_400).unlocking(Some(&holder), 4, &[is_early]);
        decode_spend(&unlocking.unwrap()).unwrap()
    };
    for no in [&[][..], &[0], &[0x80], &[0, 0], &[0, 0x80]] {
        assert_eq!(read(no), OptionSpend::Settle, "{no:?}");
    }
    for yes in [&[1][..], &[0x81], &[0x80, 0], &[0, 1], &[1, 0]] {
        assert_eq!(read(yes), OptionSpend::SettleEarly, "{yes:?}");
    }
}

fn coin_of_buyer() -> WalletCoin {
    coin(3, 1, sats(1_000_000))
}
