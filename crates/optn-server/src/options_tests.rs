use super::*;
use crate::records::Absence;
use crate::store::Store;
use crate::testing::{
    dollars, option_coins, option_collateral, payment, payment_of, spending, TempDir, Trader,
    World, DAY,
};
use optn_core::address::{p2pkh_address, Network};
use optn_core::option::{
    build_cancel, build_exercise, build_offers, build_settle, OptionTerms, MAX_RECLAIM_FEE,
    SETTLE_SECONDS,
};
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

fn signed_take(world: &World, buyer: &Trader, option: &OptionRecord) -> String {
    world.sign_option_take(buyer, std::slice::from_ref(option))
}

/// Sends what spends one option, and returns its record.
async fn submit(app: &App, signed: &str) -> Result<OptionRecord> {
    let mut options = app.submit_option_spends(signed).await?;
    assert_eq!(options.len(), 1);
    Ok(options.remove(0))
}

async fn buy(world: &World, buyer: &Trader, option: &OptionRecord) -> OptionRecord {
    let signed = signed_take(world, buyer, option);
    submit(&world.app, &signed).await.unwrap()
}

/// What the holder's wallet signs to use options, with enough of everything to do so.
fn signed_use(world: &World, holder: &Trader, options: &[OptionRecord]) -> String {
    for _ in options {
        world.fund(holder, 2 * BCH);
        world.fund_dollars(holder, 60_000);
    }
    let wallet = world.wallet(holder);
    let draft = build_exercise(&option_coins(options), &holder.public_key(), &wallet);
    holder.sign_draft(draft.unwrap())
}

fn signed_exercise(world: &World, holder: &Trader, option: &OptionRecord) -> String {
    signed_use(world, holder, std::slice::from_ref(option))
}

fn signed_cancel(world: &World, option: &OptionRecord) -> String {
    let coins = std::slice::from_ref(&option.coin);
    world
        .short
        .sign_draft(build_cancel(&option.terms, coins).unwrap())
}

/// What a keeper signs to settle an option so many seconds after its end, for no
/// more than they have to give the holder.
fn signed_settlement(
    world: &World,
    keeper: &Trader,
    option: &OptionRecord,
    seconds: i64,
) -> String {
    world.fund(keeper, 2 * BCH);
    world.fund_dollars(keeper, 60_000);
    let (terms, time) = (&option.terms, option.terms.expiry + seconds);
    let share = terms.holder_share(&option.coin.assets, time).unwrap();
    let draft = build_settle(
        terms,
        option.holder_pubkey.as_ref().unwrap(),
        &option.coin,
        share.amount(),
        time,
        &world.wallet(keeper),
        &keeper.public_key(),
    );
    keeper.sign_draft(draft.unwrap())
}

/// Moves the network's clock, and the server's as well.
fn set_time(world: &World, clock: i64) {
    world.chain.ledger().tip.median_time_past = clock;
    world.set_clock(world.now().max(clock * 1_000));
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
        let used = submit(&world.app, &signed).await;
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
        let again = submit(&world.app, &signed).await;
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
    let cancelled = submit(&world.app, &cancel).await;
    assert_eq!(cancelled.unwrap().status, OptionStatus::Cancelled);
    assert_eq!(listed(&world.app, OptionsQuery::default()), [ids[3]]);
    look(&world).await;
    let holders = [0, 2].map(|lot| now_on(&world.app, &lots[lot]).holder_pubkey.unwrap());
    assert_eq!(holders, bought);
    assert_eq!(status(&world, &lots[1]), OptionStatus::Cancelled);
    assert_eq!(status(&world, &lots[3]), OptionStatus::Open);
}

#[tokio::test]
async fn one_signature_is_enough_for_several_options() {
    let world = World::new(&[]);
    let (writer, holder) = (&world.short, &world.long);
    let calls = world.offer_options(OptionKind::Call, 2).await;
    let puts = world.offer_options(OptionKind::Put, 2).await;
    let chosen = [&calls[..], &puts[..1]].concat();
    let before = owned(&world, writer);
    let mut events = world.app.events.subscribe();

    let signed = world.sign_option_take(holder, &chosen);
    let mut bought = world.app.submit_option_spends(&signed).await.unwrap();
    assert_eq!(bought.len(), 3);
    assert_eq!(owned(&world, writer).0, before.0 + 3 * PREMIUM);
    let txid = decode(&signed).txid();
    for (index, offered) in chosen.iter().enumerate() {
        let option = now_on(&world.app, offered);
        assert!(bought.contains(&option));
        assert_eq!(option.status, OptionStatus::Bought);
        assert_eq!(
            (&option.coin.txid, option.coin.vout),
            (&txid, 2 * index as u32)
        );
        assert_eq!(option.coin.assets, offered.coin.assets);
        let event = events.try_recv().unwrap();
        assert!(event.contains("option_updated"), "{event}");
    }
    assert!(events.try_recv().is_err());
    assert_eq!(status(&world, &puts[1]), OptionStatus::Open);

    // The coins are where the records say, and all of them are used at once.
    look(&world).await;
    assert_eq!(now_on(&world.app, &bought[2]), bought[2]);
    let signed = signed_use(&world, holder, &bought);
    bought = world.app.submit_option_spends(&signed).await.unwrap();
    let used = decode(&signed).txid();
    for option in &bought {
        assert_eq!(option.status, OptionStatus::Exercised);
        assert_eq!(option.closed_txid.as_ref(), Some(&used));
    }

    // One that is gone already holds up all of them, and nothing changes.
    let calls = world.offer_options(OptionKind::Call, 2).await;
    let both = world.sign_option_take(holder, &calls);
    buy(&world, &world.third, &calls[1]).await;
    let attempts = world.chain.ledger().attempts;
    let refused = world.app.submit_option_spends(&both).await.unwrap_err();
    assert!(refused.to_string().contains("not listed here any more"));
    assert_eq!(world.chain.ledger().attempts, attempts);
    assert_eq!(now_on(&world.app, &calls[0]), calls[0]);
}

#[tokio::test]
async fn two_purchases_never_wait_for_each_other() {
    let world = World::new(&[]);
    let calls = world.offer_options(OptionKind::Call, 2).await;
    let puts = world.offer_options(OptionKind::Put, 2).await;
    let first = world.sign_option_take(&world.long, &[calls[0].clone(), puts[0].clone()]);
    let second = world.sign_option_take(&world.third, &[puts[1].clone(), calls[1].clone()]);
    // Both offerings are busy until the two purchases have lined up.
    let mut busy = Vec::new();
    for lots in [&calls, &puts] {
        busy.push(world.app.locks.lock(&lots[0].coin.txid).await);
    }
    let release = async {
        tokio::task::yield_now().await;
        drop(busy);
    };
    let purchases = async {
        let submit = |signed| world.app.submit_option_spends(signed);
        tokio::join!(submit(&first), submit(&second), release)
    };
    let done = tokio::time::timeout(std::time::Duration::from_secs(20), purchases).await;
    let (first, second, ()) = done.expect("one waits for the other");
    assert_eq!(first.unwrap().len() + second.unwrap().len(), 4);
}

#[tokio::test]
async fn an_option_is_settled_for_its_holder_after_the_end() {
    for kind in KINDS {
        let world = World::new(&[]);
        let (writer, holder, keeper) = (&world.short, &world.long, &world.third);
        let offered = offer(&world, kind).await;
        let bought = buy(&world, holder, &offered).await;
        let other = world.another_server(&[]);
        let found = other.submit_options(from_txid(&offered.coin.txid)).await;
        assert_eq!(found.unwrap(), std::slice::from_ref(&bought));
        let ended = || OptionsQuery {
            status: Some(OptionStatus::Bought),
            ended: true,
            ..OptionsQuery::default()
        };
        let expiry = bought.terms.expiry;
        world.set_clock(expiry * 1_000 - 1);
        assert!(listed(&world.app, ended()).is_empty());
        set_time(&world, expiry + SETTLE_SECONDS / 2 + 1);
        assert_eq!(listed(&world.app, ended()), [&*bought.id]);
        // Until then the server leaves it to whoever wants to settle it.
        assert_eq!(world.app.reclaim_ended_options().await, Ok(0));

        let signed = signed_settlement(&world, keeper, &bought, SETTLE_SECONDS / 2);
        let before = [writer, holder].map(|trader| owned(&world, trader));
        let settled = submit(&world.app, &signed).await.unwrap();
        let after = [writer, holder].map(|trader| owned(&world, trader));
        assert_eq!(settled.status, OptionStatus::Settled);
        assert_eq!(settled.closed_txid, Some(decode(&signed).txid()));
        let payout = settled.payout.clone().unwrap();
        assert_eq!(payout.amount(), bought.coin.assets.amount() / 4);
        let gained = |at: usize| (after[at].0 - before[at].0, after[at].1 - before[at].1);
        let of = |assets: &Assets| {
            let tokens = assets.token.as_ref().map_or(0, |token| token.amount);
            (assets.satoshis, tokens)
        };
        assert_eq!(gained(0), of(&bought.terms.strike));
        assert_eq!(gained(1), of(&payout));
        assert!(listed(&world.app, ended()).is_empty());

        // The other server finds the same on the chain.
        other.refresh_options().await;
        assert_eq!(now_on(&other, &offered), settled);
        // And when it vanishes there, the option is held again.
        world.chain.confirm(&bought.coin.txid);
        look(&world).await;
        world.chain.forget(settled.closed_txid.as_ref().unwrap());
        for _ in 0..11 {
            look(&world).await;
        }
        assert_eq!(now_on(&world.app, &offered), bought);
    }
}

#[tokio::test]
async fn a_settlement_without_a_share_is_not_sent() {
    let world = World::new(&[]);
    let offered = offer(&world, OptionKind::Call).await;
    let bought = buy(&world, &world.long, &offered).await;
    let mut settlement = decode(&signed_settlement(&world, &world.third, &bought, 60));
    settlement.outputs.truncate(1);
    set_time(&world, bought.terms.expiry + 61);
    let attempts = world.chain.ledger().attempts;
    let refused = submit(&world.app, &settlement.encode_hex()).await;
    assert!(refused.unwrap_err().to_string().contains("holder nothing"));
    assert_eq!(world.chain.ledger().attempts, attempts);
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
            ended: false,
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

/// Puts `count` options into the database that differ from `like` by their id and by `change`.
fn fill(world: &World, count: usize, like: &OptionRecord, change: impl Fn(&mut OptionRecord)) {
    let first = world.app.store.options().len();
    let copy = |n: usize| {
        let mut option = like.clone();
        option.id = format!("{:064x}:0", first + n);
        option.created_at_ms = world.now();
        change(&mut option);
        StoredOption::new(option)
    };
    let options = (0..count).map(copy).collect();
    let changes = Changes {
        options,
        ..Changes::default()
    };
    world.app.store.save(changes).unwrap();
}

#[tokio::test]
async fn nobody_can_hide_an_option_behind_others() {
    let world = World::new(&[]);
    let put = offer(&world, OptionKind::Put).await;
    let held = buy(&world, &world.long, &put).await;
    let put = offer(&world, OptionKind::Put).await;
    let call = offer(&world, OptionKind::Call).await;
    world.advance(1_000);
    let market = || listed(&world.app, OptionsQuery::default());
    let tokens = |option: &mut OptionRecord, amount| {
        option.coin.assets.token.as_mut().unwrap().amount = amount;
    };
    let largest = option_collateral(OptionKind::Put).amount();

    // A full book, and one more: the smallest goes, not the oldest.
    fill(&world, MAX_LISTED_OPTIONS - 2, &put, |option| {
        tokens(option, 2)
    });
    assert_eq!(market().len(), MAX_LISTED_OPTIONS);
    fill(&world, 1, &put, |option| tokens(option, 1));
    let smallest = format!("{:064x}:0", world.app.store.options().len() - 1);
    let book = market();
    assert_eq!(book.len(), MAX_LISTED_OPTIONS);
    assert!(book.contains(&put.id) && book.contains(&call.id) && !book.contains(&smallest));

    // Larger numbers of dollars do not push out the BCH of a call.
    let more = 10 * call.coin.assets.satoshis;
    fill(&world, MAX_LISTED_OPTIONS, &put, |option| {
        tokens(option, more)
    });
    let book = market();
    assert_eq!(book.len(), MAX_LISTED_OPTIONS);
    assert!(book.contains(&call.id) && !book.contains(&put.id));

    // Anybody can write options in the name of the holder, but not sign for them or sell them one.
    let mine = OptionsQuery {
        public_keys: Some(world.long.public_key()),
        ..OptionsQuery::default()
    };
    fill(&world, 1, &put, |option| {
        option.terms.writer_pubkey = world.long.public_key();
        tokens(option, 1);
    });
    let written = format!("{:064x}:0", world.app.store.options().len() - 1);
    fill(&world, MAX_LISTED_OPTIONS, &put, |option| {
        option.terms.writer_pubkey = world.long.public_key();
        option.signed_by_writer = false;
        tokens(option, largest + 1);
    });
    let own = listed(&world.app, mine);
    assert_eq!(own.len(), MAX_LISTED_OPTIONS);
    assert!(own.contains(&written));
    assert_eq!(own.last(), Some(&held.id), "newest first");
}

/// A bot that sells thousands of them still finds those of today.
#[tokio::test]
async fn a_long_list_keeps_the_newest_options_of_a_key() {
    let world = World::new(&[]);
    let put = offer(&world, OptionKind::Put).await;
    let used = |amount| {
        move |option: &mut OptionRecord| {
            option.status = OptionStatus::Exercised;
            option.coin.assets.token.as_mut().unwrap().amount = amount;
        }
    };
    fill(&world, MAX_LISTED_OPTIONS, &put, used(1_000));
    world.advance(1);
    fill(&world, 1, &put, used(1));
    let newest = format!("{:064x}:0", world.app.store.options().len() - 1);
    let mine = OptionsQuery {
        status: Some(OptionStatus::Exercised),
        public_keys: Some(world.short.public_key()),
        ..OptionsQuery::default()
    };
    let list = listed(&world.app, mine);
    assert_eq!(list.len(), MAX_LISTED_OPTIONS);
    assert_eq!(list[0], newest);
}

#[tokio::test]
async fn each_kind_has_half_of_a_long_list_and_what_the_other_leaves() {
    let world = World::new(&[]);
    let mut of_kind = Vec::new();
    for kind in KINDS {
        let option = StoredOption::new(offer(&world, kind).await);
        of_kind.push(Arc::new(option));
    }
    let (max, half) = (MAX_LISTED_OPTIONS, MAX_LISTED_OPTIONS / 2);
    for (made, kept) in [
        ([max + 1, 0], [max, 0]),
        ([half + 1, half], [half, half]),
        ([half - 1, max], [half - 1, half + 1]),
        ([max, half - 1], [half + 1, half - 1]),
        ([max, max], [half, half]),
    ] {
        let copies = |kind: usize| vec![of_kind[kind].clone(); made[kind]];
        let list = cut([copies(1), copies(0)].concat(), |option| {
            Reverse(option.coin.assets.amount())
        });
        let calls = list.iter().filter(|o| o.option.kind == OptionKind::Call);
        let calls = calls.count();
        assert_eq!([calls, list.len() - calls], kept, "{made:?}");
    }
}

#[tokio::test]
async fn an_offer_leaves_the_market_at_its_end() {
    let world = World::new(&[]);
    let offered = offer(&world, OptionKind::Call).await;
    let end = offered.terms.offer_end * 1_000;
    let open = || OptionsQuery {
        status: Some(OptionStatus::Open),
        ..OptionsQuery::default()
    };
    world.set_clock(end - 1);
    assert_eq!(listed(&world.app, OptionsQuery::default()), [&*offered.id]);
    assert_eq!(listed(&world.app, open()), [&*offered.id]);
    world.set_clock(end);
    assert!(listed(&world.app, OptionsQuery::default()).is_empty());
    assert!(listed(&world.app, open()).is_empty());
    // Its writer still waits for it.
    let written = OptionsQuery {
        public_keys: Some(world.short.public_key()),
        ..open()
    };
    assert_eq!(listed(&world.app, written), [&*offered.id]);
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
    let cancelled = submit(&world.app, &cancel).await;
    cancelled.unwrap();
    let late = world.another_server(&[]);
    let found = late.submit_options(from_txid(txid)).await.unwrap();
    assert_eq!(found, std::slice::from_ref(&bought));
    let signed = signed_exercise(&world, &world.long, &bought);
    let used = submit(&late, &signed).await;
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

/// Anybody can write options in the name of any key. The record says whether the
/// key itself did.
#[tokio::test]
async fn a_record_says_whether_the_writer_signed_the_offer() {
    let world = World::new(&[]);
    let (writer, stranger) = (&world.short, &world.third);
    let terms = world.option_terms(OptionKind::Call);
    let held = option_collateral(OptionKind::Call);
    let own = world.offer_options(OptionKind::Call, 2).await;
    assert!(own.iter().all(|option| option.signed_by_writer));
    let other = world.another_server(&[]);
    let known = other.submit_options(from_txid(&own[0].coin.txid)).await;
    assert!(known.unwrap()[0].signed_by_writer, "from the chain alone");

    // One new offer takes the place of two. They also pay the fee, so no coin of the wallet is in it.
    let draft = build_offers(&terms, &held, 1, &option_coins(&own), &[]).unwrap();
    let renewal = writer.sign_draft(draft);
    let renewed = world.app.submit_options(from_hex(renewal.clone())).await;
    assert!(renewed.unwrap()[0].signed_by_writer);

    // A stranger pays for the next ones.
    let by_stranger = |writer_pubkey: String| {
        world.fund(stranger, 3 * BCH);
        let named = OptionTerms {
            writer_pubkey,
            ..terms.clone()
        };
        let draft = build_offers(&named, &held, 1, &[], &world.wallet(stranger));
        decode(&stranger.sign_draft(draft.unwrap()))
    };
    let foreign = by_stranger(writer.public_key());
    let listed = world
        .app
        .submit_options(from_hex(foreign.encode_hex()))
        .await;
    assert!(!listed.unwrap()[0].signed_by_writer);

    // Their inputs look like those of the writer, but they spend something else.
    let offered = world.chain.transaction(&own[0].coin.txid).unwrap();
    let paid = &offered.inputs[0].unlocking_bytecode;
    let taken_back = &decode(&renewal).inputs[0].unlocking_bytecode;
    let coin_of_stranger = &hex::encode(foreign.inputs[0].prev_txid);
    let offer_of_stranger = &world.chain.add(by_stranger(stranger.public_key()));
    let change = offered.outputs.len() as u32 - 1;
    for (unlocking, txid, vout) in [
        (paid, coin_of_stranger, 0),
        (paid, coin_of_stranger, 1),
        (paid, &own[0].coin.txid, 0),
        (taken_back, coin_of_stranger, 0),
        (taken_back, offer_of_stranger, 0),
        (taken_back, &own[0].coin.txid, change),
    ] {
        let mut forged = by_stranger(writer.public_key());
        forged.inputs[0].unlocking_bytecode = unlocking.clone();
        forged.inputs[0].prev_txid = hex::decode(txid).unwrap().try_into().unwrap();
        forged.inputs[0].prev_vout = vout;
        let forged = world.chain.add(forged);
        let listed = world.app.submit_options(from_txid(&forged)).await.unwrap();
        assert!(!listed[0].signed_by_writer, "{txid}:{vout}");
    }
}

/// What the writer signs to put as many new offers in the place of old ones.
fn signed_renewal(world: &World, old: &[OptionRecord]) -> String {
    world.fund(&world.short, BCH);
    let terms = OptionTerms {
        premium_satoshis: PREMIUM + 1_000,
        ..old[0].terms.clone()
    };
    let (held, coins) = (option_collateral(old[0].kind), option_coins(old));
    let wallet = world.wallet(&world.short);
    let draft = build_offers(&terms, &held, old.len(), &coins, &wallet);
    world.short.sign_draft(draft.unwrap())
}

#[tokio::test]
async fn offers_that_pay_for_new_ones_are_over_at_once() {
    for kind in KINDS {
        let world = World::new(&[]);
        let old = world.offer_options(kind, 2).await;
        let other = world.another_server(&[]);
        let known = other.submit_options(from_txid(&old[0].coin.txid)).await;
        assert_eq!(known.unwrap().len(), 2);

        let signed = signed_renewal(&world, &old);
        let new = world.app.submit_options(from_hex(signed)).await.unwrap();
        // The other server is only told where to look.
        let txid = &new[0].coin.txid;
        let told = other.submit_options(from_txid(txid)).await.unwrap();
        assert_eq!(told.len(), 2);
        for app in [&*world.app, &*other] {
            let mut open = listed(app, OptionsQuery::default());
            open.sort();
            assert_eq!(open, [format!("{txid}:0"), format!("{txid}:1")]);
            for option in &old {
                let now = now_on(app, option);
                assert_eq!(now.status, OptionStatus::Cancelled);
                assert_eq!(now.closed_txid.as_ref(), Some(txid));
            }
        }
    }
}

/// Somebody buys an old offer while the new one goes out, and one of both locks
/// is held by each of them.
#[tokio::test]
async fn new_offers_hold_nobody_up_while_they_wait_for_the_old_ones() {
    let world = World::new(&[]);
    let old = world.offer_options(OptionKind::Call, 1).await;
    let signed = signed_renewal(&world, &old);
    let txid = decode(&signed).txid();
    let busy = world.app.locks.lock(&old[0].coin.txid).await;
    let app = world.app.clone();
    let listing = tokio::spawn(async move { app.submit_options(from_hex(signed)).await });
    while world.app.stored_option(&format!("{txid}:0")).is_err() {
        tokio::task::yield_now().await;
    }
    assert!(world.app.locks.try_lock(&txid).is_some());
    assert_eq!(status(&world, &old[0]), OptionStatus::Open);
    drop(busy);
    listing.await.unwrap().unwrap();
    assert_eq!(status(&world, &old[0]), OptionStatus::Cancelled);
}

/// Whether the writer signed has to be known before the offer goes out.
#[tokio::test]
async fn an_offer_waits_until_the_chain_shows_what_paid_for_it() {
    let world = World::new(&[]);
    let terms = world.option_terms(OptionKind::Call);
    let signed = world.sign_options(&terms, &option_collateral(OptionKind::Call), 1);
    let paid_by = hex::encode(decode(&signed).inputs[0].prev_txid);
    let gone = world.chain.forget(&paid_by);
    let refused = world.app.submit_options(from_hex(signed.clone())).await;
    assert!(refused.unwrap_err().to_string().contains("No such"));
    assert_eq!(world.chain.ledger().attempts, 0);
    world.chain.add(gone);
    let listed = world.app.submit_options(from_hex(signed)).await.unwrap();
    assert!(listed[0].signed_by_writer);
}

#[tokio::test]
async fn an_offer_posted_again_is_listed_the_way_the_chain_has_it() {
    let world = World::new(&[]);
    let kind = OptionKind::Call;
    let signed = world.sign_options(&world.option_terms(kind), &option_collateral(kind), 2);
    let post = async |app: &App| app.submit_options(from_hex(signed.clone())).await;
    // A chain server that is slow to show it, and one that goes away after taking it.
    world.chain.ledger().indexed = Some(0);
    let lots = post(&world.app).await.unwrap();
    assert!(lots.iter().all(|lot| lot.status == OptionStatus::Open));
    world.chain.ledger().indexed = None;
    let other = World::new(&[]);
    other.chain.ledger().leaves_after_sending = true;
    let made = other.sign_options(&other.option_terms(kind), &option_collateral(kind), 1);
    let offered = other.app.submit_options(from_hex(made)).await.unwrap();
    assert_eq!(offered[0].status, OptionStatus::Open);

    let cancel = signed_cancel(&world, &lots[0]);
    let cancelled = submit(&world.app, &cancel).await;
    cancelled.unwrap();
    let bought = buy(&world, &world.long, &lots[1]).await;
    let late = world.another_server(&[]);
    assert_eq!(post(&late).await.unwrap(), std::slice::from_ref(&bought));
    let used = signed_exercise(&world, &world.long, &bought);
    let used = submit(&world.app, &used).await;
    used.unwrap();
    let refused = post(&world.another_server(&[])).await.unwrap_err();
    assert!(refused.to_string().contains("still open"), "{refused}");
}

#[tokio::test]
async fn an_offer_nobody_answered_for_is_found_when_it_did_go_out() {
    let world = World::new(&[]);
    let kind = OptionKind::Put;
    let terms = world.option_terms(kind);
    let signed = world.sign_options(&terms, &option_collateral(kind), 2);
    let post = async || world.app.submit_options(from_hex(signed.clone())).await;
    // A refusal is an answer.
    world.chain.ledger().refusal = Some("mempool full".into());
    assert_eq!(post().await.unwrap_err().to_string(), "mempool full");
    assert!(world.app.store.options().is_empty());
    world.chain.ledger().refusal = None;

    world.chain.ledger().loses_answers = true;
    world.chain.ledger().leaves_after_sending = true;
    let unclear = post().await.unwrap_err().to_string();
    assert!(unclear.contains("not known whether"), "{unclear}");
    assert!(listed(&world.app, OptionsQuery::default()).is_empty());
    look(&world).await;
    assert!(listed(&world.app, OptionsQuery::default()).is_empty());
    world.chain.ledger().offline = false;
    look(&world).await;
    let found = listed(&world.app, OptionsQuery::default());
    assert_eq!(found.len(), 2);

    // Asking again in the dark takes nothing away.
    world.chain.ledger().offline = true;
    assert!(post().await.is_err());
    assert_eq!(listed(&world.app, OptionsQuery::default()), found);
    world.chain.ledger().offline = false;
    let clock = terms.offer_end + 1;
    world.chain.ledger().tip.median_time_past = clock;
    world.chain.ledger().loses_answers = false;
    world.chain.ledger().leaves_after_sending = false;
    world.set_clock(clock * 1_000);
    assert_eq!(world.app.reclaim_ended_options().await, Ok(2));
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

    // An offer that went out elsewhere has the same limit. One that is over still has to go home.
    let post = async |offer_end: i64, expiry: i64| {
        let terms = OptionTerms {
            offer_end,
            expiry,
            ..world.option_terms(kind)
        };
        let signed = world.sign_options(&terms, &option_collateral(kind), 1);
        let txid = world.chain.add(decode(&signed));
        world.app.submit_options(from_txid(&txid)).await
    };
    assert!(post(now + DAY, longest).await.is_ok());
    let refused = post(now + DAY, longest + 1).await.unwrap_err();
    assert!(refused.to_string().contains("a year at most"), "{refused}");
    let ended = post(now, now + DAY).await.unwrap();
    assert_eq!(ended[0].status, OptionStatus::Open);
}

#[tokio::test]
async fn one_transaction_lists_twenty_offers_at_most() {
    let world = World::new(&[]);
    let kind = OptionKind::Call;
    let terms = world.option_terms(kind);
    let locking = terms.locking_bytecode(None).unwrap();
    let lot = TxOutput::holding(&option_collateral(kind), &locking).unwrap();
    for (made, listed) in [(MAX_LOTS, MAX_LOTS), (MAX_LOTS + 1, MAX_LOTS)] {
        let mut outputs = vec![lot.clone(); made];
        outputs.push(TxOutput::new(0, terms.announcement().unwrap()).unwrap());
        let txid = world.chain.add(payment_of(outputs));
        let found = world.app.submit_options(from_txid(&txid)).await;
        assert_eq!(found.unwrap().len(), listed);
    }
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
    for offer in [from_hex(signed), from_txid(&"ab".repeat(32))] {
        let refused = mainnet.app.submit_options(offer).await;
        assert!(refused.unwrap_err().to_string().contains("no options"));
    }
    let refused = mainnet.app.claim_test_dollars("00").await.unwrap_err();
    assert!(refused.to_string().contains("no test dollars"), "{refused}");
    assert!(mainnet.chain.ledger().sent.is_empty());
}

#[tokio::test]
async fn a_spend_the_network_refuses_changes_nothing() {
    let world = World::new(&[]);
    let offered = offer(&world, OptionKind::Call).await;
    let signed = signed_take(&world, &world.long, &offered);
    world.chain.ledger().refusal = Some("mempool full".into());
    let refused = submit(&world.app, &signed).await;
    assert_eq!(refused.unwrap_err().to_string(), "mempool full");
    assert_eq!(now_on(&world.app, &offered), offered);

    world.chain.ledger().refusal = None;
    let app = &world.app;
    // A server that does not know the offer, and a payment that has nothing to do with one.
    let unknown = submit(&world.another_server(&[]), &signed).await;
    assert!(unknown.unwrap_err().to_string().contains("not listed here"));
    let payment = payment(&[(world.long.script(), 5_000)]).encode_hex();
    let refused = submit(app, &payment).await.unwrap_err();
    assert!(refused.to_string().contains("does not spend an option"));
    // Somebody else was faster.
    let elsewhere = signed_take(&world, &world.third, &offered);
    world.chain.add(decode(&elsewhere));
    let refused = submit(app, &signed).await;
    assert!(refused.unwrap_err().to_string().contains("conflict"));
    look(&world).await;
    let holder = now_on(app, &offered).holder_pubkey;
    assert_eq!(holder, Some(world.third.public_key()));
}

#[tokio::test]
async fn an_offer_is_not_sold_here_after_its_end() {
    let world = World::new(&[]);
    let lots = world.offer_options(OptionKind::Call, 2).await;
    let signed = [0, 1].map(|lot| signed_take(&world, &world.long, &lots[lot]));
    let end = lots[0].terms.offer_end * 1_000;
    world.set_clock(end);
    let late = submit(&world.app, &signed[0]).await;
    assert_eq!(late.unwrap_err().to_string(), "This offer has ended.");
    assert_eq!(status(&world, &lots[0]), OptionStatus::Open);
    // The writer can still take it back.
    let cancel = signed_cancel(&world, &lots[0]);
    let cancelled = submit(&world.app, &cancel).await;
    assert_eq!(cancelled.unwrap().status, OptionStatus::Cancelled);
    world.set_clock(end - 1);
    let bought = submit(&world.app, &signed[1]).await;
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
            set_time(&world, clock);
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
        // Somebody may still settle it for the holder.
        let end = terms.expiry + SETTLE_SECONDS;
        assert_eq!(at(end).await, 0);
        assert_eq!(at(end + 1).await, 1);
        let expired = now_on(&world.app, &bought);
        assert_eq!(expired.status, OptionStatus::Expired);
        assert!(expired.closed_txid.is_some());
        assert_eq!(at(end + 2).await, 0);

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
        .add(decode(&signed_take(&world, &world.long, &stuck)));
    let clock = stuck.terms.offer_end + 1;
    world.chain.ledger().tip.median_time_past = clock;
    world.set_clock(clock * 1_000);
    assert_eq!(world.app.reclaim_ended_options().await, Ok(1));
    assert_eq!(status(&world, &other), OptionStatus::Refunded);
    assert_eq!(status(&world, &stuck), OptionStatus::Open);
    look(&world).await;
    assert_eq!(status(&world, &stuck), OptionStatus::Bought);
}

/// A writer who follows the price makes many offers. What somebody bought stays for good.
#[tokio::test]
async fn offers_that_nobody_bought_are_forgotten_a_week_after_their_end() {
    let dir = TempDir::new();
    let world = World::with_store(Store::open(dir.path()).unwrap(), &[]);
    let lots = world.offer_options(OptionKind::Put, 3).await;
    let end = lots[0].terms.offer_end;
    let taken_back = submit(&world.app, &signed_cancel(&world, &lots[0])).await;
    buy(&world, &world.long, &lots[1]).await;
    fill(&world, 1, &lots[0], |option| {
        option.status = OptionStatus::Dropped
    });
    set_time(&world, end + 1);
    assert_eq!(world.app.reclaim_ended_options().await, Ok(1));
    let left_at = |seconds: i64| {
        world.set_clock((end + seconds) * 1_000);
        world.app.forget_unsold_options().unwrap();
        world.app.store.options().len()
    };
    assert_eq!(left_at(7 * DAY - 1), 4);
    // The two that were spent may still come back while no block has that. The dropped one has gone.
    assert_eq!(left_at(7 * DAY), 3);
    let refunded = now_on(&world.app, &lots[2]);
    for option in [taken_back.unwrap(), refunded] {
        world.chain.confirm(&option.closed_txid.unwrap());
    }
    world.app.refresh_options().await;
    assert_eq!(left_at(7 * DAY - 1), 3);
    assert_eq!(left_at(7 * DAY), 1);
    let left = Store::open(dir.path()).unwrap().options();
    assert_eq!((left.len(), &left[0].option.id), (1, &lots[1].id));
    assert_eq!(left[0].option.status, OptionStatus::Bought);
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
                .add(decode(&signed_take(&world, &world.long, lot)));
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

/// The writer takes all lots back in one transaction, which no server is told about.
fn cancel_together(world: &World, lots: &[OptionRecord]) -> String {
    let mut cancel = decode(&signed_cancel(world, &lots[0]));
    for lot in &lots[1..] {
        let other = decode(&signed_cancel(world, lot));
        cancel.inputs.extend(other.inputs);
    }
    world.chain.add(cancel)
}

#[tokio::test]
async fn what_strangers_send_to_a_script_is_read_once() {
    // What one look asks: the coins, the history, and transactions it has not seen.
    let asked = async |world: &World| {
        let before = world.chain.ledger().asked;
        look(world).await;
        world.chain.ledger().asked - before
    };
    for payments in [MAX_READS - 1, MAX_READS] {
        let world = World::new(&[]);
        let lots = world.offer_options(OptionKind::Put, MAX_LOTS).await;
        assert_eq!(asked(&world).await, 1, "one question for all lots");
        let cancelled = cancel_together(&world, &lots);
        let script = lots[0].terms.locking_bytecode(None).unwrap();
        for _ in 0..payments {
            world.chain.add(payment(&[(script.clone(), 1_000)]));
        }
        let is_known = |status| lots.iter().all(|lot| self::status(&world, lot) == status);
        assert_eq!(asked(&world).await, 2 + MAX_READS);
        if payments == MAX_READS {
            // The one that matters was next.
            assert!(is_known(OptionStatus::Open));
            assert_eq!(asked(&world).await, 2 + 1);
        }
        assert!(is_known(OptionStatus::Cancelled));
        assert_eq!(asked(&world).await, 2 + 1);
        world.chain.confirm(&cancelled);
        look(&world).await;
        assert_eq!(asked(&world).await, 0);

        // The same for a server that is only told the txid.
        let other = world.another_server(&[]);
        let post = async || {
            let before = world.chain.ledger().asked;
            let refused = other.submit_options(from_txid(&lots[0].coin.txid)).await;
            let asked = world.chain.ledger().asked - before;
            (refused.unwrap_err().to_string(), asked)
        };
        // The offer, the coin that paid for it, and then the same look.
        let (refused, count) = post().await;
        assert_eq!(count, 2 + 2 + MAX_READS);
        if payments == MAX_READS {
            assert!(refused.contains("more transactions than one look"));
        }
        let (refused, count) = post().await;
        assert!(refused.contains("still open"), "{refused}");
        assert_eq!(count, 2 + 2 + 1);
    }
}

#[test]
fn what_is_remembered_of_transactions_has_a_limit() {
    let spending_coins = |count: u32| {
        let mut transaction = spending(&"ab".repeat(32), 0);
        let input = transaction.inputs.remove(0);
        let coin = |prev_vout| TxInput {
            prev_vout,
            ..input.clone()
        };
        transaction.inputs = (0..count).map(coin).collect();
        transaction
    };
    let coin = format!("{}:0", "ab".repeat(32));
    let is_known = |known: &SpentCoins, transaction: &Transaction| {
        let txid = transaction.txid();
        !known.may_spend(&txid, "another coin")
    };
    let mut known = SpentCoins::default();
    let large = spending_coins(MAX_REMEMBERED as u32 - 3);
    let small = spending_coins(1);
    known.remember(&large);
    known.remember(&small);
    known.remember(&small);
    assert!(is_known(&known, &large) && is_known(&known, &small));
    assert!(known.may_spend(&large.txid(), &coin) && known.may_spend(&small.txid(), &coin));
    // It is full now, and starts again.
    let next = spending_coins(0);
    known.remember(&next);
    assert!(!is_known(&known, &large) && !is_known(&known, &small));
    assert!(is_known(&known, &next));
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
async fn a_use_that_vanishes_leaves_a_purchase_in_a_block_alone() {
    let world = World::new(&[]);
    let offered = offer(&world, OptionKind::Call).await;
    let bought = buy(&world, &world.long, &offered).await;
    world.chain.confirm(&offered.coin.txid);
    world.chain.confirm(&bought.coin.txid);
    look(&world).await;
    let signed = signed_exercise(&world, &world.long, &bought);
    let used = submit(&world.app, &signed).await;
    world.chain.forget(&used.unwrap().closed_txid.unwrap());
    for _ in 0..10 {
        look(&world).await;
        assert_eq!(status(&world, &offered), OptionStatus::Exercised);
    }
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
    let second = decode(&signed_take(&world, &world.third, &lots[0]));
    let txid = world.chain.add(second);
    // The writer's cancel loses against a purchase.
    let cancel = signed_cancel(&world, &lots[1]);
    let cancelled = submit(&world.app, &cancel).await;
    let cancelled = cancelled.unwrap().closed_txid.unwrap();
    world.chain.forget(&cancelled);
    let purchase = decode(&signed_take(&world, &world.third, &lots[1]));
    world.chain.add(purchase);
    // A purchase loses although its buyer has used the option already.
    let used = buy(&world, &world.long, &lots[2]).await;
    let exercise = signed_exercise(&world, &world.long, &used);
    let closed = submit(&world.app, &exercise).await;
    world.chain.forget(&closed.unwrap().closed_txid.unwrap());
    world.chain.forget(&used.coin.txid);
    let purchase = decode(&signed_take(&world, &world.third, &lots[2]));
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
    let used = submit(&world.app, &signed).await;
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
    world.chain.ledger().indexed = Some(0);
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

#[tokio::test]
async fn a_block_gives_way_only_to_another_one() {
    let world = World::new(&[]);
    let offered = offer(&world, OptionKind::Call).await;
    world.chain.confirm(&offered.coin.txid);
    let first = buy(&world, &world.long, &offered).await;
    world.chain.confirm(&first.coin.txid);
    look(&world).await;
    // The chain server shows the offer but not its purchase: it may only be behind.
    world.chain.forget(&first.coin.txid);
    for _ in 0..15 {
        look(&world).await;
    }
    assert_eq!(now_on(&world.app, &offered), first);
    // Another purchase in its place says that the first one is gone.
    let second = decode(&signed_take(&world, &world.third, &offered));
    let second = world.chain.add(second);
    look(&world).await;
    let bought = now_on(&world.app, &offered);
    assert_eq!(bought.holder_pubkey, Some(world.third.public_key()));
    assert_eq!(bought.coin.txid, second);
    world.chain.confirm(&second);
    look(&world).await;
    let stored = world.app.stored_option(&offered.id).unwrap();
    assert_eq!(stored.confirmed_txid, Some(second));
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
