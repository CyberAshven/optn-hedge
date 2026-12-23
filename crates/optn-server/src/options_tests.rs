use super::*;
use crate::records::Absence;
use crate::testing::{dollars, option_collateral, payment, payment_of, Trader, World, DAY};
use optn_core::address::{p2pkh_address, Network};
use optn_core::option::{build_cancel, build_exercise, OptionKind, MAX_RECLAIM_FEE};
use optn_core::tokens::{build_claim, TEST_DOLLARS_PER_CLAIM};
use optn_core::tx::{Assets, TxOutput};

const MINUTE: i64 = 60_000;
const BCH: i64 = 100_000_000;
const PREMIUM: i64 = 150_000;
const KINDS: [OptionKind; 2] = [OptionKind::Call, OptionKind::Put];

fn from_hex(hex: String) -> SubmitOfferRequest {
    SubmitOfferRequest {
        transaction_hex: Some(hex),
        txid: None,
    }
}

fn from_txid(txid: &str) -> SubmitOfferRequest {
    SubmitOfferRequest {
        transaction_hex: None,
        txid: Some(txid.into()),
    }
}

async fn offer(world: &World, kind: OptionKind) -> OptionRecord {
    world.offer_options(kind, 1).await.remove(0)
}

async fn buy(world: &World, buyer: &Trader, option: &OptionRecord) -> OptionRecord {
    let signed = world.sign_option_take(buyer, option);
    let bought = world.app.submit_option_spend(&option.id, &signed).await;
    bought.unwrap()
}

/// What the holder's wallet signs to use the option, with enough of everything to do so.
fn signed_exercise(world: &World, holder: &Trader, option: &OptionRecord) -> String {
    world.fund(holder, 2 * BCH);
    world.fund_dollars(holder, 60_000);
    let (coin, key) = (&option.coin, holder.public_key());
    let draft = build_exercise(&option.terms, &key, coin, &world.wallet(holder));
    holder.sign_draft(draft.unwrap())
}

fn signed_cancel(world: &World, option: &OptionRecord) -> String {
    let draft = build_cancel(&option.terms, &option.coin).unwrap();
    world.short.sign_draft(draft)
}

fn decode(hex: &str) -> Transaction {
    Transaction::decode_hex(hex).unwrap()
}

/// Everything on a trader's address.
fn owned(world: &World, trader: &Trader) -> (i64, i64) {
    let coins = world.chain.utxos(&trader.script()).unwrap();
    let amount = |coin: &crate::chain::Utxo| coin.token.as_ref().map_or(0, |token| token.amount);
    (
        coins.iter().map(|coin| coin.satoshis).sum(),
        coins.iter().map(amount).sum(),
    )
}

fn now_on(app: &App, option: &OptionRecord) -> OptionRecord {
    app.stored_option(&option.id).unwrap().option
}

fn status(world: &World, option: &OptionRecord) -> OptionStatus {
    now_on(&world.app, option).status
}

fn listed(app: &App, query: OptionsQuery) -> Vec<String> {
    let options = app.list_options(&query);
    options.into_iter().map(|option| option.id).collect()
}

/// One pass over the chain a minute after the last one.
async fn look(world: &World) {
    world.advance(MINUTE);
    world.app.refresh_options().await;
}

// -- from the offer to the end ----------------------------------------------

#[tokio::test]
async fn both_kinds_go_from_offer_to_exercise() {
    for kind in KINDS {
        let world = World::new(&[]);
        let (writer, holder) = (&world.short, &world.long);
        let offered = offer(&world, kind).await;
        assert_eq!((offered.kind, offered.status), (kind, OptionStatus::Open));
        assert_eq!(offered.id, offered.coin.outpoint());
        assert_eq!(offered.coin.assets, option_collateral(kind));
        assert_eq!(offered.terms, world.option_terms(kind));
        assert_eq!(listed(&world.app, OptionsQuery::default()), [&*offered.id]);

        let before = owned(&world, writer);
        let bought = buy(&world, holder, &offered).await;
        assert_eq!(bought.status, OptionStatus::Bought);
        assert_eq!(bought.holder_pubkey, Some(holder.public_key()));
        assert_eq!(bought.bought_txid.as_ref(), Some(&bought.coin.txid));
        assert_eq!((&bought.id, bought.coin.vout), (&offered.id, 0));
        assert_eq!(bought.coin.assets, offered.coin.assets);
        let (satoshis, tokens) = owned(&world, writer);
        assert_eq!((satoshis, tokens), (before.0 + PREMIUM, before.1));
        assert!(listed(&world.app, OptionsQuery::default()).is_empty());

        let signed = signed_exercise(&world, holder, &bought);
        let had = owned(&world, holder);
        let used = world.app.submit_option_spend(&offered.id, &signed).await;
        let used = used.unwrap();
        assert_eq!(used.status, OptionStatus::Exercised);
        assert_eq!(used.closed_txid, Some(decode(&signed).txid()));
        let strike = &offered.terms.strike;
        let strike_tokens = strike.token.as_ref().map_or(0, |token| token.amount);
        assert_eq!(
            owned(&world, writer),
            (satoshis + strike.satoshis, tokens + strike_tokens)
        );
        let has = owned(&world, holder);
        match kind {
            OptionKind::Call => {
                assert_eq!(has.1, had.1 - 60_000);
                assert!((BCH - 5_000..BCH).contains(&(has.0 - had.0)));
            }
            OptionKind::Put => {
                assert_eq!(has.1, had.1 + 40_000);
                assert!((BCH - 5_000..BCH + 5_000).contains(&(had.0 - has.0)));
            }
        }
        // Nothing can happen to it any more.
        let again = world.app.submit_option_spend(&offered.id, &signed).await;
        assert!(again.unwrap_err().to_string().contains("does not spend"));
    }
}

#[tokio::test]
async fn every_lot_has_a_life_of_its_own() {
    let world = World::new(&[]);
    let lots = world.offer_options(OptionKind::Call, 4).await;
    let ids: Vec<&str> = lots.iter().map(|lot| lot.id.as_str()).collect();
    let mut open = listed(&world.app, OptionsQuery::default());
    open.sort();
    assert_eq!(open, ids);

    let bought = [&world.long, &world.third].map(|buyer| buyer.public_key());
    buy(&world, &world.long, &lots[0]).await;
    buy(&world, &world.third, &lots[2]).await;
    let cancel = signed_cancel(&world, &lots[1]);
    let cancelled = world.app.submit_option_spend(ids[1], &cancel).await;
    assert_eq!(cancelled.unwrap().status, OptionStatus::Cancelled);
    assert_eq!(listed(&world.app, OptionsQuery::default()), [ids[3]]);
    look(&world).await;
    let holders = [0, 2].map(|lot| now_on(&world.app, &lots[lot]).holder_pubkey.unwrap());
    assert_eq!(holders, bought);
    assert_eq!(status(&world, &lots[1]), OptionStatus::Cancelled);
    assert_eq!(status(&world, &lots[3]), OptionStatus::Open);

    // The purchase of one lot does nothing to another.
    let signed = world.sign_option_take(&world.long, &lots[3]);
    let wrong = world.app.submit_option_spend(ids[1], &signed).await;
    assert!(wrong.unwrap_err().to_string().contains("does not spend"));
    assert_eq!(status(&world, &lots[3]), OptionStatus::Open);
}

#[tokio::test]
async fn options_are_found_by_status_and_by_key() {
    let world = World::new(&[]);
    let first = offer(&world, OptionKind::Call).await;
    world.advance(1_000);
    let second = offer(&world, OptionKind::Put).await;
    world.advance(1_000);
    let third = offer(&world, OptionKind::Call).await;
    buy(&world, &world.long, &first).await;
    buy(&world, &world.third, &second).await;
    let find = |status, keys: &[&Trader], limit| {
        let keys: Vec<String> = keys.iter().map(|trader| trader.public_key()).collect();
        let public_keys = (!keys.is_empty()).then(|| keys.join(","));
        let query = OptionsQuery {
            status,
            public_keys,
            limit,
        };
        listed(&world.app, query)
    };
    let bought = Some(OptionStatus::Bought);
    assert_eq!(find(None, &[], None), [&*third.id]);
    assert_eq!(find(bought, &[], None), [&*second.id, &first.id]);
    assert_eq!(find(bought, &[], Some(1)), [&*second.id]);
    let everything = [&*third.id, &second.id, &first.id];
    assert_eq!(find(None, &[&world.short], None), everything);
    assert_eq!(find(None, &[&world.long], None), [&*first.id]);
    let both = [&world.third, &world.long];
    assert_eq!(find(None, &both, None), [&*second.id, &first.id]);
    assert_eq!(find(Some(OptionStatus::Open), &both, None), [""; 0]);
}

#[tokio::test]
async fn another_server_needs_nothing_but_the_chain() {
    let world = World::new(&[]);
    let lots = world.offer_options(OptionKind::Put, 2).await;
    let txid = &lots[0].coin.txid;
    let other = world.another_server(&[]);
    let found = other.submit_options(from_txid(txid)).await.unwrap();
    assert_eq!(found, lots);
    assert_eq!(
        other.submit_options(from_txid(txid)).await.unwrap(),
        found,
        "a second time"
    );
    assert_eq!(world.chain.ledger().sent.len(), 1);

    // Bought on one server, seen on the other.
    let bought = buy(&world, &world.long, &lots[0]).await;
    other.refresh_options().await;
    assert_eq!(now_on(&other, &lots[0]), bought);
    // A server that hears of it only now still serves its holder, but does not
    // list what is over already.
    let cancel = signed_cancel(&world, &lots[1]);
    let cancelled = world.app.submit_option_spend(&lots[1].id, &cancel).await;
    cancelled.unwrap();
    let late = world.another_server(&[]);
    let found = late.submit_options(from_txid(txid)).await.unwrap();
    assert_eq!(found, std::slice::from_ref(&bought));
    let signed = signed_exercise(&world, &world.long, &bought);
    let used = late.submit_option_spend(&lots[0].id, &signed).await;
    let used = used.unwrap();
    for app in [&world.app, &other] {
        app.refresh_options().await;
        assert_eq!(now_on(app, &lots[0]), used);
        assert_eq!(now_on(app, &lots[1]).status, OptionStatus::Cancelled);
    }
    let refused = world.another_server(&[]);
    let refused = refused.submit_options(from_txid(txid)).await;
    assert!(refused.unwrap_err().to_string().contains("still open"));
}

// -- what is refused --------------------------------------------------------

#[tokio::test]
async fn what_is_no_option_is_refused_before_anything_is_sent() {
    let world = World::new(&[]);
    let refuse = async |request, reason: &str| {
        let refused = world.app.submit_options(request).await.unwrap_err();
        assert!(refused.to_string().contains(reason), "{refused}");
    };
    refuse(SubmitOfferRequest::default(), "transactionHex or a").await;
    refuse(from_txid("ab"), "transactionHex or a").await;
    refuse(from_txid(&"ab".repeat(32)), "No such").await;
    refuse(from_hex("00".into()), "").await;
    let plain = payment(&[(world.short.script(), 5_000)]);
    refuse(from_hex(plain.encode_hex()), "announces no valid option").await;

    // Another token than the dollars this server knows, on either side.
    let foreign = |assets: &mut Assets| {
        assets.token.as_mut().unwrap().category = "ab".repeat(32);
    };
    let mut call = world.option_terms(OptionKind::Call);
    foreign(&mut call.strike);
    let signed = world.sign_options(&call, &option_collateral(OptionKind::Call), 1);
    refuse(from_hex(signed), "TEST-USD only").await;
    let mut held = option_collateral(OptionKind::Put);
    foreign(&mut held);
    let put = world.option_terms(OptionKind::Put);
    let made = |outputs: Vec<TxOutput>| from_hex(payment_of(outputs).encode_hex());
    let announcement = |terms: &OptionTerms| TxOutput::new(0, terms.announcement().unwrap());
    let locked = |terms: &OptionTerms, held: &Assets| {
        TxOutput::holding(held, &terms.locking_bytecode(None).unwrap()).unwrap()
    };
    let outputs = vec![locked(&put, &held), announcement(&put).unwrap()];
    refuse(made(outputs), "TEST-USD only").await;

    // An announcement whose coin is missing, or holds the wrong thing.
    let reason = "holds the option it announces";
    refuse(made(vec![announcement(&put).unwrap()]), reason).await;
    let wrong = option_collateral(OptionKind::Call);
    let outputs = vec![locked(&put, &wrong), announcement(&put).unwrap()];
    refuse(made(outputs), reason).await;
    assert!(world.chain.ledger().sent.is_empty());
    let query = OptionsQuery {
        public_keys: Some(world.short.public_key()),
        ..OptionsQuery::default()
    };
    assert!(listed(&world.app, query).is_empty());
}

#[tokio::test]
async fn an_offer_ends_in_the_future_and_within_a_year() {
    let world = World::new(&[]);
    let now = world.now() / 1_000;
    let kind = OptionKind::Call;
    let submit = async |offer_end: i64, expiry: i64| {
        let terms = OptionTerms {
            offer_end,
            expiry,
            ..world.option_terms(kind)
        };
        let signed = world.sign_options(&terms, &option_collateral(kind), 1);
        world.app.submit_options(from_hex(signed)).await
    };
    let refused = submit(now, now + DAY).await.unwrap_err().to_string();
    assert!(refused.contains("end before it starts"), "{refused}");
    assert!(submit(now + 1, now + DAY).await.is_ok());
    let longest = now + MAX_OPTION_SECONDS;
    assert!(submit(now + DAY, longest).await.is_ok());
    let refused = submit(now + DAY, longest + 1).await.unwrap_err();
    assert!(refused.to_string().contains("a year at most"), "{refused}");
    assert_eq!(world.chain.ledger().sent.len(), 2);
}

#[tokio::test]
async fn there_are_no_options_on_mainnet_yet() {
    let fees = [0x11, 0x22].map(|byte| p2pkh_address(Network::Mainnet.prefix(), &[byte; 20]));
    let mainnet = World::new(&[
        ("BCH_NETWORK", "mainnet"),
        ("OPTN_HEDGE_FEE_RECIPIENT_1", &fees[0]),
        ("OPTN_HEDGE_FEE_RECIPIENT_2", &fees[1]),
    ]);
    let chipnet = World::new(&[]);
    assert!(chipnet.app.has_options() && !mainnet.app.has_options());
    let kind = OptionKind::Call;
    let signed = mainnet.sign_options(&mainnet.option_terms(kind), &option_collateral(kind), 1);
    let refused = mainnet.app.submit_options(from_hex(signed)).await;
    assert!(refused.unwrap_err().to_string().contains("no options"));
    let refused = mainnet.app.claim_test_dollars("00").await.unwrap_err();
    assert!(refused.to_string().contains("no test dollars"), "{refused}");
    assert!(mainnet.chain.ledger().sent.is_empty());
}

#[tokio::test]
async fn a_spend_the_network_refuses_changes_nothing() {
    let world = World::new(&[]);
    let offered = offer(&world, OptionKind::Call).await;
    let signed = world.sign_option_take(&world.long, &offered);
    world.chain.ledger().refusal = Some("mempool full".into());
    let refused = world.app.submit_option_spend(&offered.id, &signed).await;
    assert_eq!(refused.unwrap_err().to_string(), "mempool full");
    assert_eq!(now_on(&world.app, &offered), offered);

    world.chain.ledger().refusal = None;
    let app = &world.app;
    let unknown = app.submit_option_spend("ab:0", &signed).await.unwrap_err();
    assert_eq!(unknown.to_string(), "Option not found.");
    // Somebody else was faster.
    let elsewhere = world.sign_option_take(&world.third, &offered);
    world.chain.add(decode(&elsewhere));
    let refused = app.submit_option_spend(&offered.id, &signed).await;
    assert!(refused.unwrap_err().to_string().contains("conflict"));
    look(&world).await;
    let holder = now_on(app, &offered).holder_pubkey;
    assert_eq!(holder, Some(world.third.public_key()));
}

#[tokio::test]
async fn an_offer_is_not_sold_here_after_its_end() {
    let world = World::new(&[]);
    let lots = world.offer_options(OptionKind::Call, 2).await;
    let signed = [0, 1].map(|lot| world.sign_option_take(&world.long, &lots[lot]));
    let end = lots[0].terms.offer_end * 1_000;
    world.set_clock(end);
    let late = world.app.submit_option_spend(&lots[0].id, &signed[0]).await;
    assert_eq!(late.unwrap_err().to_string(), "This offer has ended.");
    assert_eq!(status(&world, &lots[0]), OptionStatus::Open);
    // The writer can still take it back.
    let cancel = signed_cancel(&world, &lots[0]);
    let cancelled = world.app.submit_option_spend(&lots[0].id, &cancel).await;
    assert_eq!(cancelled.unwrap().status, OptionStatus::Cancelled);
    world.set_clock(end - 1);
    let bought = world.app.submit_option_spend(&lots[1].id, &signed[1]).await;
    assert_eq!(bought.unwrap().status, OptionStatus::Bought);
}

// -- sending home -----------------------------------------------------------

#[tokio::test]
async fn what_nobody_buys_or_uses_goes_home() {
    for kind in KINDS {
        let world = World::new(&[]);
        let writer = &world.short;
        let lots = world.offer_options(kind, 2).await;
        let bought = buy(&world, &world.long, &lots[0]).await;
        let terms = &bought.terms;
        let before = owned(&world, writer);
        let at = async |clock: i64| {
            world.chain.ledger().tip.median_time_past = clock;
            world.set_clock(world.now().max(clock * 1_000));
            let before = world.chain.ledger().attempts;
            let sent = world.app.reclaim_ended_options().await.unwrap();
            let tried = world.chain.ledger().attempts - before;
            assert_eq!(tried, sent, "tried before the network allows it");
            sent
        };
        // A locktime is final once the median time past is above it.
        assert_eq!(at(terms.offer_end).await, 0);
        assert_eq!(at(terms.offer_end + 1).await, 1);
        assert_eq!(status(&world, &lots[1]), OptionStatus::Refunded);
        assert_eq!(status(&world, &bought), OptionStatus::Bought);
        assert_eq!(at(terms.expiry).await, 0);
        assert_eq!(at(terms.expiry + 1).await, 1);
        let expired = now_on(&world.app, &bought);
        assert_eq!(expired.status, OptionStatus::Expired);
        assert!(expired.closed_txid.is_some());
        assert_eq!(at(terms.expiry + 2).await, 0);

        let (held, after) = (&bought.coin.assets, owned(&world, writer));
        let tokens = held.token.as_ref().map_or(0, |token| token.amount);
        assert_eq!(after.1 - before.1, 2 * tokens);
        let fees = 2 * held.satoshis - (after.0 - before.0);
        assert!((1..=2 * MAX_RECLAIM_FEE).contains(&fees), "{fees}");
    }
}

#[tokio::test]
async fn one_option_that_cannot_be_sent_home_does_not_hold_up_the_rest() {
    let world = World::new(&[]);
    let stuck = offer(&world, OptionKind::Call).await;
    let other = offer(&world, OptionKind::Put).await;
    world
        .chain
        .add(decode(&world.sign_option_take(&world.long, &stuck)));
    let clock = stuck.terms.offer_end + 1;
    world.chain.ledger().tip.median_time_past = clock;
    world.set_clock(clock * 1_000);
    assert_eq!(world.app.reclaim_ended_options().await, Ok(1));
    assert_eq!(status(&world, &other), OptionStatus::Refunded);
    assert_eq!(status(&world, &stuck), OptionStatus::Open);
    look(&world).await;
    assert_eq!(status(&world, &stuck), OptionStatus::Bought);
}

// -- following the chain ----------------------------------------------------

#[tokio::test]
async fn whatever_happens_elsewhere_is_picked_up() {
    for kind in KINDS {
        let world = World::new(&[]);
        let lots = world.offer_options(kind, 3).await;
        // Strangers can send whatever they like to the script of an offer.
        let script = lots[0].terms.locking_bytecode(None).unwrap();
        for _ in 0..3 {
            world.chain.add(payment(&[(script.clone(), 1_000)]));
        }
        world.chain.add(decode(&signed_cancel(&world, &lots[0])));
        for lot in &lots[1..] {
            world
                .chain
                .add(decode(&world.sign_option_take(&world.long, lot)));
        }
        world.chain.add(payment(&[(script, 1_000)]));
        look(&world).await;
        assert_eq!(status(&world, &lots[0]), OptionStatus::Cancelled);
        let bought = now_on(&world.app, &lots[1]);
        assert_eq!(bought.status, OptionStatus::Bought);

        // Bought and used between two looks.
        let used = decode(&signed_exercise(&world, &world.long, &bought));
        let txid = world.chain.add(used);
        let draft = build_reclaim(
            &lots[2].terms,
            Some(&world.long.public_key()),
            &now_on(&world.app, &lots[2]).coin,
        );
        world.chain.add(draft.unwrap().unsigned.transaction);
        look(&world).await;
        let used = now_on(&world.app, &lots[1]);
        assert_eq!(used.status, OptionStatus::Exercised);
        assert_eq!(used.closed_txid, Some(txid));
        assert_eq!(status(&world, &lots[2]), OptionStatus::Expired);
    }
}

#[tokio::test]
async fn a_purchase_that_vanishes_is_undone_after_a_while() {
    let world = World::new(&[]);
    let offered = offer(&world, OptionKind::Call).await;
    world.chain.confirm(&offered.coin.txid);
    let bought = buy(&world, &world.long, &offered).await;
    let purchase = world.chain.forget(&bought.coin.txid);
    for _ in 0..9 {
        look(&world).await;
        assert_eq!(status(&world, &offered), OptionStatus::Bought);
    }
    // It was only a chain server that lagged behind.
    world.chain.add(purchase.clone());
    look(&world).await;
    let stored = world.app.stored_option(&offered.id).unwrap();
    assert_eq!((stored.option, stored.absent), (bought.clone(), None));

    world.chain.forget(&bought.coin.txid);
    // The first look starts the count, and ten minutes have to pass after it.
    for _ in 0..10 {
        look(&world).await;
        assert_eq!(status(&world, &offered), OptionStatus::Bought);
    }
    look(&world).await;
    assert_eq!(now_on(&world.app, &offered), offered);
    assert_eq!(listed(&world.app, OptionsQuery::default()), [&*offered.id]);
    // And if it does come back, it counts again.
    world.chain.add(purchase);
    look(&world).await;
    assert_eq!(now_on(&world.app, &offered), bought);
}

#[tokio::test]
async fn few_looks_far_apart_prove_nothing() {
    let world = World::new(&[]);
    let offered = offer(&world, OptionKind::Call).await;
    buy(&world, &world.long, &offered).await;
    let bought = now_on(&world.app, &offered);
    world.chain.forget(&bought.coin.txid);
    for looks in 1..=4 {
        world.advance(60 * MINUTE);
        world.app.refresh_options().await;
        let stored = world.app.stored_option(&offered.id).unwrap();
        assert_eq!(stored.option.status, OptionStatus::Bought);
        assert_eq!(
            stored.absent.map(|absent: Absence| absent.looks),
            Some(looks)
        );
    }
    world.app.refresh_options().await;
    assert_eq!(status(&world, &offered), OptionStatus::Open);
}

#[tokio::test]
async fn another_spend_of_the_same_coin_counts_at_once() {
    let world = World::new(&[]);
    let lots = world.offer_options(OptionKind::Call, 3).await;
    // The first buyer's payment is replaced by that of another one.
    let first = buy(&world, &world.long, &lots[0]).await;
    world.chain.forget(&first.coin.txid);
    let second = decode(&world.sign_option_take(&world.third, &lots[0]));
    let txid = world.chain.add(second);
    // The writer's cancel loses against a purchase.
    let cancel = signed_cancel(&world, &lots[1]);
    let cancelled = world.app.submit_option_spend(&lots[1].id, &cancel).await;
    let cancelled = cancelled.unwrap().closed_txid.unwrap();
    world.chain.forget(&cancelled);
    let purchase = decode(&world.sign_option_take(&world.third, &lots[1]));
    world.chain.add(purchase);
    // A purchase loses although its buyer has used the option already.
    let used = buy(&world, &world.long, &lots[2]).await;
    let exercise = signed_exercise(&world, &world.long, &used);
    let closed = world.app.submit_option_spend(&used.id, &exercise).await;
    world.chain.forget(&closed.unwrap().closed_txid.unwrap());
    world.chain.forget(&used.coin.txid);
    let purchase = decode(&world.sign_option_take(&world.third, &lots[2]));
    world.chain.add(purchase);

    look(&world).await;
    for lot in &lots {
        let option = now_on(&world.app, lot);
        assert_eq!(option.status, OptionStatus::Bought);
        assert_eq!(option.holder_pubkey, Some(world.third.public_key()));
        assert_eq!(option.closed_txid, None);
    }
    assert_eq!(now_on(&world.app, &lots[0]).coin.txid, txid);
}

#[tokio::test]
async fn an_offer_that_never_confirms_is_dropped_and_can_come_back() {
    let world = World::new(&[]);
    let offered = offer(&world, OptionKind::Put).await;
    let bought = buy(&world, &world.long, &offered).await;
    let purchase = world.chain.forget(&bought.coin.txid);
    let funding = world.chain.forget(&offered.coin.txid);
    for _ in 0..10 {
        look(&world).await;
        assert_eq!(status(&world, &offered), OptionStatus::Bought);
    }
    look(&world).await;
    let dropped = now_on(&world.app, &offered);
    assert_eq!(dropped.status, OptionStatus::Dropped);
    assert_eq!(
        (&dropped.holder_pubkey, &dropped.bought_txid),
        (&None, &None)
    );
    assert_eq!(dropped.coin, offered.coin);
    assert!(listed(&world.app, OptionsQuery::default()).is_empty());
    for _ in 0..3 {
        look(&world).await;
        let stored = world.app.stored_option(&offered.id).unwrap();
        assert_eq!((stored.option, stored.absent), (dropped.clone(), None));
    }

    world.chain.add(funding.clone());
    look(&world).await;
    assert_eq!(now_on(&world.app, &offered), offered);
    world.chain.add(purchase);
    look(&world).await;
    assert_eq!(now_on(&world.app, &offered), bought);

    // Dropped again, and posted again by its writer.
    let other = World::new(&[]);
    let offered = offer(&other, OptionKind::Put).await;
    let funding = other.chain.forget(&offered.coin.txid);
    for _ in 0..11 {
        look(&other).await;
    }
    assert_eq!(status(&other, &offered), OptionStatus::Dropped);
    let sources = other.chain.add(funding);
    let again = other.app.submit_options(from_txid(&sources)).await.unwrap();
    assert_eq!(
        (&again[0].id, again[0].status),
        (&offered.id, OptionStatus::Open)
    );
    assert_eq!(status(&other, &offered), OptionStatus::Open);

    // Nobody looks for it forever.
    let other = World::new(&[]);
    let offered = offer(&other, OptionKind::Put).await;
    other.chain.forget(&offered.coin.txid);
    for _ in 0..11 {
        look(&other).await;
    }
    let stored = other.app.stored_option(&offered.id).unwrap();
    let until = offered.terms.offer_end + LOOK_FOR_DROPPED_SECONDS;
    assert!(stored.is_watched(until - 1) && !stored.is_watched(until));
}

#[tokio::test]
async fn what_was_in_a_block_stays() {
    let world = World::new(&[]);
    let lots = world.offer_options(OptionKind::Call, 3).await;
    let bought = buy(&world, &world.long, &lots[1]).await;
    let held = buy(&world, &world.long, &lots[2]).await;
    let signed = signed_exercise(&world, &world.long, &held);
    let used = world.app.submit_option_spend(&lots[2].id, &signed).await;
    let used = used.unwrap();
    let is_watched = |option: &OptionRecord| {
        let stored = world.app.stored_option(&option.id).unwrap();
        stored.is_watched(world.now() / 1_000)
    };
    assert!(is_watched(&used));
    let moves = [&lots[0].coin.txid, &bought.coin.txid, &held.coin.txid];
    for txid in moves.into_iter().chain(&used.closed_txid) {
        world.chain.confirm(txid);
    }
    look(&world).await;
    // The one that is over is not looked at any more.
    assert!(is_watched(&lots[0]) && is_watched(&bought) && !is_watched(&used));

    // A chain server that knows nothing changes nothing.
    world.chain.ledger().forgetful = true;
    for _ in 0..15 {
        look(&world).await;
    }
    assert_eq!(now_on(&world.app, &lots[0]), lots[0]);
    assert_eq!(now_on(&world.app, &lots[1]), bought);
    assert_eq!(now_on(&world.app, &lots[2]), used);
    world.chain.ledger().offline = true;
    look(&world).await;
    assert_eq!(now_on(&world.app, &lots[1]), bought);
}

// -- test dollars -----------------------------------------------------------

#[tokio::test]
async fn test_dollars_come_out_of_the_faucet_and_nothing_else_does() {
    let world = World::new(&[]);
    let claimer = &world.long;
    let faucet = faucet_locking_bytecode();
    let full = TxOutput::holding(&dollars(100_000_000), &faucet).unwrap();
    let txid = world.chain.add(payment_of(vec![full]));
    world.fund(claimer, 10_000);
    let coin = Holding {
        txid,
        vout: 0,
        assets: dollars(100_000_000),
    };
    let claim = build_claim(&coin, &world.wallet(claimer)).unwrap();
    let signed = claimer.sign_draft(claim);
    let sent = world.app.claim_test_dollars(&signed).await.unwrap();
    assert_eq!(sent, decode(&signed).txid());
    assert_eq!(owned(&world, claimer).1, TEST_DOLLARS_PER_CLAIM);
    let left = world.chain.utxos(&faucet).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(
        left[0].token,
        dollars(100_000_000 - TEST_DOLLARS_PER_CLAIM).token
    );

    // This is no way to send other transactions.
    let other = payment(&[(claimer.script(), 5_000), (faucet, 1_000)]);
    let refused = world.app.claim_test_dollars(&other.encode_hex()).await;
    assert!(refused.unwrap_err().to_string().contains("not a claim"));
    for hex in ["00", ""] {
        assert!(world.app.claim_test_dollars(hex).await.is_err());
    }
    assert_eq!(world.chain.ledger().attempts, 1);
}
