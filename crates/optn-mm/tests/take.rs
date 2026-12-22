//! On-chain offers: the bot's choice of offers, and its own check of the
//! transactions the server prepares, against `vectors/generate-take.mts`.

use optn_mm::bch::{verify_schnorr, Key, Transaction};
use optn_mm::hedge::{check_take, has_terms_of_series, lots_to_take, OfferTerms, OnchainOffer};
use optn_mm::{sign_own_inputs, Coin, SideInput};
use serde::Deserialize;

const MAX_FEE_BPS: u64 = 100;
/// Just after the price message of the vectors.
const NOW: u64 = 1_800_000_090;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Take {
    offer: OnchainOffer,
    lots: u64,
    coin: Coin,
    unsigned_tx_hex: String,
    signed_tx_hex: String,
    pays_satoshis: String,
}

fn takes() -> Vec<Take> {
    serde_json::from_str(include_str!("vectors/take.json")).unwrap()
}

fn bot() -> Key {
    Key::from_secret(&[0x11; 32]).unwrap()
}

fn decode(hex: &str) -> Transaction {
    Transaction::decode(&hex::decode(hex).unwrap()).unwrap()
}

fn check(take: &Take, tx: &Transaction) -> Result<u64, String> {
    check_take(
        tx,
        &take.offer,
        take.lots,
        &bot(),
        &take.coin,
        MAX_FEE_BPS,
        NOW,
    )
}

#[test]
fn accepts_real_takes_and_signs_them_like_libauth() {
    let takes = takes();
    assert_eq!(takes.len(), 5);
    for take in &takes {
        let pays = check(take, &decode(&take.unsigned_tx_hex)).unwrap();
        assert_eq!(pays.to_string(), take.pays_satoshis);
        let mine = SideInput {
            txid: take.coin.txid.clone(),
            vout: take.coin.vout,
            satoshis: take.coin.satoshis.clone(),
            locking_bytecode_hex: hex::encode(bot().p2pkh_locking_bytecode()),
        };
        // The 2026 VM accepted this exact transaction when the vectors were made.
        let signed = sign_own_inputs(&take.unsigned_tx_hex, &[mine], &bot()).unwrap();
        assert_eq!(signed, take.signed_tx_hex);
    }
}

#[test]
fn rejects_any_other_contract() {
    for take in &takes() {
        let good = decode(&take.unsigned_tx_hex);
        for delta in [-1i64, 1] {
            let mut tx = good.clone();
            tx.outputs[0].value = tx.outputs[0].value.checked_add_signed(delta).unwrap();
            assert!(check(take, &tx).unwrap_err().contains("not the contract"));
        }
        let mut tx = good.clone();
        tx.outputs[0].locking_field[10] ^= 1;
        assert!(check(take, &tx).unwrap_err().contains("not the contract"));

        // Every term that ends up in the contract matters.
        let changes: [fn(&mut OnchainOffer); 5] = [
            |o| o.terms.owner_pubkey = o.terms.oracle_public_key.clone(),
            |o| o.terms.duration_in_seconds += 1,
            |o| o.terms.low_liquidation_bps += 1,
            |o| o.terms.high_liquidation_bps += 1,
            |o| o.terms.nominal_units_per_lot += 1,
        ];
        for change in changes {
            let mut offer = take.offer.clone();
            change(&mut offer);
            let result = check_take(
                &good,
                &offer,
                take.lots,
                &bot(),
                &take.coin,
                MAX_FEE_BPS,
                NOW,
            );
            assert!(result.unwrap_err().contains("not the contract"));
        }
        let mut offer = take.offer.clone();
        offer.terms.oracle_public_key = offer.terms.owner_pubkey.clone();
        let result = check_take(
            &good,
            &offer,
            take.lots,
            &bot(),
            &take.coin,
            MAX_FEE_BPS,
            NOW,
        );
        assert!(result.unwrap_err().contains("not signed"));
        let more = check_take(
            &good,
            &take.offer,
            take.lots + 1,
            &bot(),
            &take.coin,
            MAX_FEE_BPS,
            NOW,
        );
        assert!(more.unwrap_err().contains("not the contract"));
    }
}

#[test]
fn rejects_a_take_that_costs_too_much_or_spends_other_coins() {
    let own_lock = bot().p2pkh_locking_bytecode();
    for take in &takes() {
        let good = decode(&take.unsigned_tx_hex);
        let mut tx = good.clone();
        let change = tx
            .outputs
            .iter_mut()
            .find(|o| o.locking_field == own_lock)
            .unwrap();
        change.value -= change.value / 2;
        assert!(check(take, &tx).unwrap_err().contains("the take costs"));

        let mut tx = good.clone();
        tx.inputs.push(tx.inputs[0].clone());
        assert!(check(take, &tx).unwrap_err().contains("inputs"));
        let mut tx = good.clone();
        tx.inputs.swap(0, 1);
        assert!(check(take, &tx).is_err());
        let mut other = take.coin.clone();
        other.vout += 1;
        let result = check_take(
            &good,
            &take.offer,
            take.lots,
            &bot(),
            &other,
            MAX_FEE_BPS,
            NOW,
        );
        assert!(result.unwrap_err().contains("different coin"));
    }
}

#[test]
fn rejects_a_start_price_outside_the_offer() {
    let take = &takes()[0];
    let tx = decode(&take.unsigned_tx_hex);
    // The vectors start at 412.34 USD, signed at 1800000060.
    let with = |change: fn(&mut OnchainOffer)| {
        let mut offer = take.offer.clone();
        change(&mut offer);
        check_take(&tx, &offer, take.lots, &bot(), &take.coin, MAX_FEE_BPS, NOW)
    };
    assert!(with(|o| o.terms.min_start_price = 41_234).is_ok());
    assert!(with(|o| o.terms.min_start_price = 41_235).is_err());
    assert!(with(|o| o.terms.max_start_price = 41_234).is_ok());
    assert!(with(|o| o.terms.max_start_price = 41_233).is_err());
    assert!(with(|o| o.terms.valid_from = 1_800_000_060).is_ok());
    assert!(with(|o| o.terms.valid_from = 1_800_000_061).is_err());
    assert!(with(|o| o.terms.valid_until = 1_800_000_060).is_ok());
    assert!(with(|o| o.terms.valid_until = 1_800_000_059).is_err());
}

#[test]
fn checks_schnorr_signatures_like_libauth() {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Case {
        public_key_hex: String,
        digest_hex: String,
        signature_hex: String,
        valid: bool,
    }
    let cases: Vec<Case> = serde_json::from_str(include_str!("vectors/schnorr.json")).unwrap();
    let bytes = |text: &str| hex::decode(text).unwrap();
    for case in &cases {
        let key: [u8; 33] = bytes(&case.public_key_hex).try_into().unwrap();
        let digest: [u8; 32] = bytes(&case.digest_hex).try_into().unwrap();
        let signature = bytes(&case.signature_hex);
        assert_eq!(verify_schnorr(&key, &digest, &signature), case.valid);
        for at in [0, 31, 32, 63] {
            let mut changed = signature.clone();
            changed[at] ^= 1;
            assert!(!verify_schnorr(&key, &digest, &changed));
        }
        let mut other = digest;
        other[0] ^= 1;
        assert!(!verify_schnorr(&key, &other, &signature));
        assert!(!verify_schnorr(&key, &digest, &signature[..63]));
    }
    // Both kinds are in the file, so the rule about the nonce point is really tested.
    let valid = cases.iter().filter(|case| case.valid).count();
    assert!(valid >= 6 && cases.len() - valid >= 6);
}

#[test]
fn rejects_a_start_price_the_oracle_did_not_sign() {
    for take in &takes() {
        let offer_index = if take.offer.terms.side == "short" {
            0
        } else {
            1
        };
        let good = decode(&take.unsigned_tx_hex);
        let script = &good.inputs[offer_index].unlocking_bytecode;
        // Pushes: lots, 20-byte hash, 33-byte key, 64-byte signature, 16-byte message.
        let lots_push = if script[0] <= 75 {
            1 + script[0] as usize
        } else {
            1
        };
        let signature_at = lots_push + 21 + 34 + 1;
        assert_eq!(script[signature_at - 1], 64);
        let mut zeroed = good.clone();
        zeroed.inputs[offer_index].unlocking_bytecode[signature_at..signature_at + 64].fill(0);
        assert!(check(take, &zeroed).unwrap_err().contains("not signed"));
        // A better-looking price under the old signature is no price either.
        let mut forged = good.clone();
        forged.inputs[offer_index].unlocking_bytecode[signature_at + 64 + 1 + 12] ^= 1;
        assert!(check(take, &forged).unwrap_err().contains("not signed"));
    }
}

#[test]
fn rejects_a_start_price_from_the_wrong_time() {
    let take = &takes()[0];
    let tx = decode(&take.unsigned_tx_hex);
    let at = |now| {
        check_take(
            &tx,
            &take.offer,
            take.lots,
            &bot(),
            &take.coin,
            MAX_FEE_BPS,
            now,
        )
    };
    assert!(at(1_800_000_360).is_ok());
    assert!(at(1_800_000_361).unwrap_err().contains("301 seconds old"));
    assert!(at(1_799_999_760).is_ok());
    assert!(at(1_799_999_759).unwrap_err().contains("301 seconds ahead"));
}

#[test]
fn knows_the_terms_of_every_series() {
    #[derive(Deserialize)]
    struct Series {
        id: String,
        terms: OfferTerms,
    }
    let all: Vec<Series> = serde_json::from_str(include_str!("vectors/series.json")).unwrap();
    assert_eq!(all.len(), 9 * 16);
    for one in &all {
        for other in &all {
            assert_eq!(
                has_terms_of_series(&one.terms, &other.id),
                one.id == other.id
            );
        }
    }
    // A label cannot hide another oracle, size or liquidation price.
    let good = &all[0];
    let changes: [fn(&mut OfferTerms); 6] = [
        |t| t.oracle_public_key = t.owner_pubkey.clone(),
        |t| t.nominal_units_per_lot += 1,
        |t| t.low_liquidation_bps += 1,
        |t| t.high_liquidation_bps -= 1,
        |t| t.duration_in_seconds += 1,
        |t| t.is_simple_hedge = !t.is_simple_hedge,
    ];
    for change in changes {
        let mut terms = good.terms.clone();
        change(&mut terms);
        assert!(!has_terms_of_series(&terms, &good.id));
    }
    for unknown in ["", "USD", "USD-HEDGE", "USD-HEDGE-2D", "GBP-HEDGE-1D"] {
        assert!(!has_terms_of_series(&good.terms, unknown));
    }
}

#[test]
fn takes_only_offers_at_least_as_good_as_its_own_quotes() {
    let series = vec!["USD-HEDGE-7D".to_string()];
    let now = 1_800_000_100;
    let lots =
        |offer: &OnchainOffer, limits, max| lots_to_take(offer, "02bot", &series, limits, max, now);
    let short = takes()[0].offer.clone(); // pays up to 15 bps, 10 lots, at least 1
    assert_eq!(lots(&short, (-15, 15), 4), Some(4));
    assert_eq!(lots(&short, (-16, 16), 4), None);
    let long = takes()[1].offer.clone(); // wants at least 15 bps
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
        |o| o.status = "filled".into(),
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
