//! `optn-core` for the web page. The page writes a JSON request into memory it
//! got from `optn_alloc`, `optn_call` answers it with JSON, and `optn_free`
//! takes both back. `apps/web/src/core/core.ts` is the other end.

mod hedge;
#[cfg(test)]
mod hedge_tests;

use hedge::{
    cancel_offer, choose_coins, close_contract, direct_funds, offer_limits, prove_cancel,
    prove_order, signed_price, take_funds, Matched, NewOrder, OfferForm, Take, Tick,
};
use optn_core::address::{locking_bytecode_to_address, Network};
use optn_core::direct::DirectTerms;
use optn_core::draft::{Draft, Holding, WalletCoin};
use optn_core::market::{hedge_price, options_price, Deal};
use optn_core::offer::OfferTerms;
use optn_core::offer_series::OnchainOffer;
use optn_core::option::{
    build_cancel, build_exercise, build_offers, build_reclaim, build_settle, build_take,
    OptionCoin, OptionKind, OptionTerms, MIN_SATOSHIS,
};
use optn_core::premium::{premium, round_prices, usual_end, worth, USUAL_VOLATILITY};
use optn_core::series::Side;
use optn_core::tokens::{
    build_claim, dollar_tokens, faucet_locking_bytecode, TEST_DOLLARS_PER_CLAIM,
};
use optn_core::tx::Assets;
use optn_core::types::{Contract, MutualCloseKind};
use optn_core::{bail, Error, Result, SATS_PER_BCH};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
#[serde(
    tag = "method",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum Request {
    DollarTokens {
        network: Network,
    },
    /// Where the test dollars wait, and how many one claim gives.
    Faucet {
        network: Network,
    },
    ClaimTestDollars {
        coin: Holding,
        wallet: Vec<WalletCoin>,
        prompt: String,
    },
    OfferOption {
        terms: OptionTerms,
        collateral: Assets,
        lots: usize,
        wallet: Vec<WalletCoin>,
        prompt: String,
    },
    TakeOptions {
        offers: Vec<OptionCoin>,
        wallet: Vec<WalletCoin>,
        prompt: String,
    },
    ExerciseOptions {
        options: Vec<OptionCoin>,
        holder: String,
        wallet: Vec<WalletCoin>,
        prompt: String,
    },
    CancelOptions {
        terms: OptionTerms,
        coins: Vec<Holding>,
        prompt: String,
    },
    /// The least the holder gets from a settlement at `time`.
    HolderShare {
        terms: OptionTerms,
        collateral: Assets,
        time: i64,
    },
    SettleOption {
        terms: OptionTerms,
        holder: String,
        coin: Holding,
        #[serde(with = "optn_core::number::text")]
        payout: i64,
        time: i64,
        wallet: Vec<WalletCoin>,
        keeper: String,
        prompt: String,
    },
    ReclaimOption {
        terms: OptionTerms,
        holder: Option<String>,
        coin: Holding,
    },
    /// Coins that hold `satoshis` together, the largest first, or one of this key.
    ChooseCoins {
        wallet: Vec<WalletCoin>,
        #[serde(with = "optn_core::number::text")]
        satoshis: i64,
        public_key: Option<String>,
    },
    /// The most that a side can end up paying for a contract with free terms.
    DirectFunds {
        terms: DirectTerms,
        side: Side,
        price: i64,
    },
    OfferLimits {
        series_id: String,
    },
    OfferFunds {
        form: OfferForm,
        price: i64,
        now: i64,
    },
    PostOffer {
        form: OfferForm,
        tick: Tick,
        wallet: Vec<WalletCoin>,
        now: i64,
    },
    TakeFunds {
        terms: OfferTerms,
        price: i64,
        lots: i64,
    },
    TakeOffer(Box<Take>),
    CancelOffer {
        offer: OnchainOffer,
    },
    ProveOrder {
        order: NewOrder,
        coins: Vec<WalletCoin>,
    },
    ProveCancel {
        order_id: String,
        coins: Vec<WalletCoin>,
    },
    CommitCoins(Box<Matched>),
    FundContract(Box<Matched>),
    SignedPrice {
        oracle_public_key: String,
        tick: Tick,
        now: i64,
    },
    CloseContract {
        contract: Box<Contract>,
        kind: MutualCloseKind,
        #[serde(default, with = "optn_core::number::option_text")]
        settlement_price: Option<i64>,
        side: Side,
    },
    /// What one BCH changes hands for in a contract that starts at `price`,
    /// with the premium. Nothing when there is no such price.
    HedgePrice {
        deal: Deal,
        price: i64,
        premium_bps: i32,
    },
    /// The same for whoever buys these options together and uses them.
    OptionPrice {
        offers: Vec<OptionCoin>,
    },
    /// Prices of one BCH at which others write options too, farther and farther away.
    RoundPrices {
        kind: OptionKind,
        price: i64,
        count: usize,
    },
    /// When options end that run for at least so many days.
    UsualEnd {
        start: i64,
        days: i64,
    },
    /// About what the right is worth to sell or to buy so many satoshis at
    /// `strike` for one BCH, while it costs `price`.
    UsualPremium {
        kind: OptionKind,
        #[serde(with = "optn_core::number::text")]
        satoshis: i64,
        strike: i64,
        price: i64,
        seconds: i64,
    },
}

impl Request {
    fn answer(self) -> Result<Value> {
        let (draft, prompt) = match self {
            Request::DollarTokens { network } => return Ok(json!(dollar_tokens(network))),
            Request::Faucet { network } => {
                if network == Network::Mainnet {
                    bail!("There are no test dollars on mainnet.");
                }
                let faucet = faucet_locking_bytecode();
                return Ok(json!({
                    "address": locking_bytecode_to_address(network.prefix(), &faucet)?,
                    "perClaim": TEST_DOLLARS_PER_CLAIM.to_string(),
                }));
            }
            Request::ClaimTestDollars {
                coin,
                wallet,
                prompt,
            } => (build_claim(&coin, &wallet)?, prompt),
            Request::OfferOption {
                terms,
                collateral,
                lots,
                wallet,
                prompt,
            } => (
                build_offers(&terms, &collateral, lots, &[], &wallet)?,
                prompt,
            ),
            Request::TakeOptions {
                offers,
                wallet,
                prompt,
            } => (build_take(&offers, &wallet)?, prompt),
            Request::ExerciseOptions {
                options,
                holder,
                wallet,
                prompt,
            } => (build_exercise(&options, &holder, &wallet)?, prompt),
            Request::CancelOptions {
                terms,
                coins,
                prompt,
            } => (build_cancel(&terms, &coins)?, prompt),
            Request::HolderShare {
                terms,
                collateral,
                time,
            } => return Ok(json!(terms.holder_share(&collateral, time)?)),
            Request::SettleOption {
                terms,
                holder,
                coin,
                payout,
                time,
                wallet,
                keeper,
                prompt,
            } => (
                build_settle(&terms, &holder, &coin, payout, time, &wallet, &keeper)?,
                prompt,
            ),
            Request::ReclaimOption {
                terms,
                holder,
                coin,
            } => (
                build_reclaim(&terms, holder.as_deref(), &coin)?,
                String::new(),
            ),
            Request::ChooseCoins {
                wallet,
                satoshis,
                public_key,
            } => {
                let coins = choose_coins(&wallet, satoshis.into(), public_key.as_deref())?;
                return Ok(json!(coins));
            }
            Request::DirectFunds { terms, side, price } => {
                return Ok(json!(direct_funds(&terms, side, price)?.to_string()))
            }
            Request::OfferLimits { series_id } => return offer_limits(&series_id),
            Request::OfferFunds { form, price, now } => {
                return Ok(json!(form.funds(price, now)?.to_string()))
            }
            Request::PostOffer {
                form,
                tick,
                wallet,
                now,
            } => return form.post(&tick, &wallet, now),
            Request::TakeFunds { terms, price, lots } => {
                return Ok(json!(take_funds(&terms, price, lots).to_string()))
            }
            Request::TakeOffer(take) => return take.check(),
            Request::CancelOffer { offer } => return cancel_offer(&offer),
            Request::ProveOrder { order, coins } => return prove_order(order, &coins),
            Request::ProveCancel { order_id, coins } => return prove_cancel(&order_id, &coins),
            Request::CommitCoins(matched) => return matched.commit(),
            Request::FundContract(matched) => return matched.fund(),
            Request::SignedPrice {
                oracle_public_key,
                tick,
                now,
            } => return Ok(json!(signed_price(&oracle_public_key, &tick, now)?)),
            Request::CloseContract {
                contract,
                kind,
                settlement_price,
                side,
            } => return close_contract(&contract, kind, settlement_price, side),
            Request::HedgePrice {
                deal,
                price,
                premium_bps,
            } => return Ok(json!(hedge_price(deal, price, premium_bps))),
            Request::OptionPrice { offers } => return Ok(json!(options_price(&offers))),
            Request::RoundPrices { kind, price, count } => {
                return Ok(json!(round_prices(kind, price, count)))
            }
            Request::UsualEnd { start, days } => return Ok(json!(usual_end(start, days))),
            Request::UsualPremium {
                kind,
                satoshis,
                strike,
                price,
                seconds,
            } => {
                if satoshis < MIN_SATOSHIS || strike <= 0 || price <= 0 || seconds <= 0 {
                    bail!("A right without an amount, a price or an end has no premium.");
                }
                let dollars = strike as f64 * satoshis as f64 / SATS_PER_BCH as f64;
                let volatility = USUAL_VOLATILITY;
                let worth = worth(kind, satoshis, dollars, price as f64, seconds, volatility);
                return Ok(json!(premium(worth).to_string()));
            }
        };
        to_sign(&draft, &prompt)
    }
}

/// What the page hands to the wallet, and which key signs which input.
fn to_sign(draft: &Draft, prompt: &str) -> Result<Value> {
    Ok(json!({
        "request": draft.request(prompt)?,
        "signers": draft.signers,
        "minerFee": draft.unsigned.miner_fee().to_string(),
    }))
}

fn answer(request: &[u8]) -> Value {
    let answer = serde_json::from_slice::<Request>(request)
        .map_err(|error| Error::new(format!("Invalid request: {error}")))
        .and_then(Request::answer);
    match answer {
        Ok(value) => json!({ "ok": value }),
        Err(error) => json!({ "error": error.to_string() }),
    }
}

/// Memory for a request of `length` bytes.
#[no_mangle]
pub extern "C" fn optn_alloc(length: usize) -> *mut u8 {
    Box::into_raw(vec![0u8; length].into_boxed_slice()).cast()
}

/// Takes back memory of `optn_alloc`, or an answer of `optn_call`.
///
/// # Safety
/// `pointer` and `length` come from one of the two, and are given back once.
#[no_mangle]
pub unsafe extern "C" fn optn_free(pointer: *mut u8, length: usize) {
    drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
        pointer, length,
    )));
}

/// Answers a request with the address of the answer in the upper 32 bits and
/// its length in the lower ones.
///
/// # Safety
/// `pointer` points to `length` bytes that hold the request.
#[no_mangle]
pub unsafe extern "C" fn optn_call(pointer: *const u8, length: usize) -> u64 {
    let answer = answer(std::slice::from_raw_parts(pointer, length)).to_string();
    let answer = answer.into_bytes().into_boxed_slice();
    let length = answer.len() as u64;
    (Box::into_raw(answer).cast::<u8>() as u64) << 32 | length
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bad_request_is_answered_with_the_reason() {
        let ask = |request: &str| answer(request.as_bytes());
        let tokens = ask(r#"{"method":"dollarTokens","network":"chipnet"}"#);
        assert_eq!(tokens["ok"][0]["symbol"], "TEST-USD");
        let none = ask(r#"{"method":"dollarTokens","network":"mainnet"}"#);
        assert_eq!(none, json!({ "ok": [] }));
        let faucet = ask(r#"{"method":"faucet","network":"chipnet"}"#);
        assert_eq!(faucet["ok"]["perClaim"], "1000000");
        let faucet = ask(r#"{"method":"faucet","network":"mainnet"}"#);
        assert_eq!(
            faucet,
            json!({ "error": "There are no test dollars on mainnet." })
        );
        for bad in ["", "{}", r#"{"method":"other"}"#] {
            let error = ask(bad)["error"].to_string();
            assert!(error.contains("Invalid request"), "{error}");
        }
    }

    #[test]
    fn a_form_shows_the_price_with_the_premium() {
        let ask = |request: Value| answer(request.to_string().as_bytes())["ok"].clone();
        let hedge = |deal: &str, bps: i32| {
            ask(json!({"method": "hedgePrice", "deal": deal, "price": 18_255, "premiumBps": bps}))
        };
        assert_eq!(hedge("sell", 25), json!(18_209));
        assert_eq!(hedge("buy", -25), json!(18_301));
        assert_eq!(hedge("buy", -10_000), json!(null));
        let option = json!({
            "terms": {"writerPubkey": "", "premiumSatoshis": "17170", "offerEnd": 1, "expiry": 2,
                "strike": {"satoshis": "1000000"}},
            "coin": {"txid": "", "vout": 0, "satoshis": "2000",
                "token": {"category": "ab", "amount": "162"}}
        });
        let price = ask(json!({"method": "optionPrice", "offers": [option]}));
        assert_eq!(price, json!(15_926));
    }

    #[test]
    fn a_writer_starts_from_what_others_choose_too() {
        let ask = |request: Value| answer(request.to_string().as_bytes());
        let prices =
            ask(json!({"method": "roundPrices", "kind": "put", "price": 18_255, "count": 3}));
        assert_eq!(prices["ok"], json!([18_500, 18_000, 17_500]));
        let end = ask(json!({"method": "usualEnd", "start": 1_798_200_001, "days": 7}));
        assert_eq!(end["ok"], json!(1_799_409_600));
        let premium = |satoshis: i64, strike: i64, price: i64, seconds: i64| {
            ask(json!({
                "method": "usualPremium", "kind": "put", "satoshis": satoshis.to_string(),
                "strike": strike, "price": price, "seconds": seconds,
            }))
        };
        assert_eq!(premium(1_000_000, 38_000, 40_000, 604_800)["ok"], "19600");
        // Half the price, and at once.
        assert_eq!(premium(10_000, 1, 2, 1)["ok"], "546");
        for (satoshis, strike, price, seconds) in [
            (9_999, 1, 1, 1),
            (10_000, 0, 1, 1),
            (10_000, 1, 0, 1),
            (10_000, 1, 1, 0),
        ] {
            let refused = premium(satoshis, strike, price, seconds)["error"].to_string();
            assert!(refused.contains("has no premium"), "{refused}");
        }
    }
}
