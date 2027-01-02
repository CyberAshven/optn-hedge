// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! The peer-to-peer book: offers with terms the maker chose freely. Taking one
//! creates a contract at the oracle's newest signed price.

use crate::app::App;
use crate::records::{P2pOffer, P2pStatus, StoredP2pOffer};
use crate::store::Changes;
use optn_core::anyhedge::{create_contract, fee_records, NewContract};
use optn_core::crypto::{parse_public_key, verify_digest_signature};
use optn_core::direct::cancel_offer_digest;
use optn_core::economy::Economy;
use optn_core::fees::{fee_outputs, FeeBasis};
use optn_core::number;
use optn_core::oracle::{Oracle, SignedPrice};
use optn_core::series::LOT_CURRENCY_UNITS;
use optn_core::types::{other_side, Contract, FeeOutputRecord, Mode, PriceTick, Side};
use optn_core::{bail, Error, Result, SATS_PER_BCH};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Prices older than this many attestation periods open no contract.
pub const MAX_START_AGE_PERIODS: i64 = 2;
const MAX_CLOCK_LEAD_SECONDS: i64 = 120;
/// Miner fee shown with an estimate.
pub const ESTIMATED_MINER_FEE: i64 = 600;
const DAY: i64 = 86_400;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateOfferRequest {
    pub oracle_public_key: String,
    pub maker_side: Side,
    pub mode: Mode,
    pub maker_address: String,
    pub maker_mutual_redeem_public_key: String,
    pub collateral_bch: f64,
    pub low_liquidation_price_multiplier: f64,
    pub high_liquidation_price_multiplier: f64,
    pub duration_in_seconds: f64,
    pub maker_premium_bps: Option<f64>,
    pub expires_in_seconds: Option<f64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TakeRequest {
    pub taker_address: String,
    pub taker_mutual_redeem_public_key: String,
}

/// How a maker proves that an offer is theirs.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelRequest {
    pub cancel_token: Option<String>,
    /// Over `sha256("OPTN-HEDGE-CANCEL-OFFER:<offer id>")`; preferred over the token.
    pub signature: Option<String>,
}

/// An offer with what it would come to at the newest price. The estimates are
/// `null` while there is no price.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnrichedOffer {
    #[serde(flatten)]
    pub offer: P2pOffer,
    pub estimated_start_price: Option<i64>,
    #[serde(serialize_with = "number::option::serialize")]
    pub estimated_human_start_price: Option<f64>,
    #[serde(serialize_with = "number::option::serialize")]
    pub estimated_nominal_units: Option<f64>,
    #[serde(serialize_with = "number::option_text::serialize")]
    pub estimated_maker_input_satoshis: Option<i64>,
    #[serde(serialize_with = "number::option_text::serialize")]
    pub estimated_taker_input_satoshis: Option<i64>,
    #[serde(serialize_with = "number::option_text::serialize")]
    pub estimated_total_dev_fee_satoshis: Option<i64>,
    pub dev_fee_outputs: Vec<FeeOutputRecord>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfferFilter {
    pub oracle_public_key: Option<String>,
    pub taker_side: Option<String>,
    pub mode: Option<String>,
}

fn random_hex(bytes: usize) -> String {
    let mut random = vec![0u8; bytes];
    getrandom::fill(&mut random).expect("the system has randomness");
    hex::encode(random)
}

fn compressed_key(text: &str) -> Result<String> {
    let key = text.trim().to_lowercase();
    parse_public_key(&key).map_err(|_| {
        Error::new("Mutual redemption public key must be a 33-byte compressed hex key (starts with 02 or 03, 66 hex chars).")
    })?;
    Ok(key)
}

/// Compares every byte, so the time taken says nothing about the token.
fn same_secret(a: &str, b: &str) -> bool {
    let differences = a
        .bytes()
        .zip(b.bytes())
        .fold(0, |sum, (x, y)| sum | (x ^ y));
    a.len() == b.len() && differences == 0
}

impl App {
    /// The settlement fee of a contract that does not exist yet.
    pub fn estimated_fees(
        &self,
        economy: &Economy,
        duration_seconds: i64,
        seed: &str,
    ) -> Result<Vec<FeeOutputRecord>> {
        let basis = FeeBasis {
            nominal_units: economy.nominal_units,
            start_price: economy.start_price,
            long_input: economy.long_input,
            collateral: economy.payout_sats,
            duration_seconds,
        };
        let usd = self.prices.bch_usd();
        fee_records(fee_outputs(&self.config.fees, &basis, usd, seed))
    }

    /// `MAX_ORDER_LOTS` holds for contracts with free terms too, whatever currency their oracle has.
    /// Like in a series, both sides together lock at most twice what the contract is worth.
    fn check_size(&self, economy: &Economy) -> Result<()> {
        let hedged = self.cents(economy.nominal_units_x_sats / economy.start_price)?;
        self.check_cents(hedged, self.cents(economy.payout_sats)?)
    }

    /// What so many satoshis are worth now. In whole cents, or a contract of exactly the
    /// largest size could be too large by a rounding error.
    pub fn cents(&self, satoshis: i128) -> Result<f64> {
        let Some(usd) = self.prices.bch_usd() else {
            bail!("There is no dollar price to measure the contract with. Try again in about a minute.");
        };
        Ok((satoshis as f64 * usd * 100.0 / SATS_PER_BCH as f64).round())
    }

    /// Refuses a contract that is worth too much, or holds more than twice that.
    pub fn check_cents(&self, worth: f64, locked: f64) -> Result<()> {
        let most = self.config.max_order_lots * LOT_CURRENCY_UNITS;
        if worth.max(locked / 2.0) > most as f64 * 100.0 {
            bail!("A contract on this server can be worth at most {most} USD at its start, and hold at most twice as much.");
        }
        Ok(())
    }

    pub fn enrich(&self, offer: &P2pOffer) -> Result<EnrichedOffer> {
        let oracle = self.prices.oracle(&offer.oracle_public_key)?;
        let mut enriched = EnrichedOffer {
            offer: offer.clone(),
            estimated_start_price: None,
            estimated_human_start_price: None,
            estimated_nominal_units: None,
            estimated_maker_input_satoshis: None,
            estimated_taker_input_satoshis: None,
            estimated_total_dev_fee_satoshis: None,
            dev_fee_outputs: Vec::new(),
        };
        let Some(tick) = self.prices.tick(&offer.oracle_public_key) else {
            return Ok(enriched);
        };
        let economy = offer.terms().economy(oracle, tick.price_value);
        let input = |side| match side {
            Side::Short => economy.short_input as i64,
            Side::Long => economy.long_input as i64,
        };
        let fees = self.estimated_fees(&economy, offer.duration_in_seconds, &offer.id)?;
        enriched.estimated_start_price = Some(tick.price_value);
        enriched.estimated_human_start_price =
            Some(tick.price_value as f64 / oracle.attestation_scaling as f64);
        enriched.estimated_nominal_units = Some(economy.nominal_units);
        enriched.estimated_maker_input_satoshis = Some(input(offer.maker_side));
        enriched.estimated_taker_input_satoshis =
            Some(input(offer.taker_side) + ESTIMATED_MINER_FEE);
        enriched.estimated_total_dev_fee_satoshis = Some(fees.iter().map(|f| f.satoshis).sum());
        enriched.dev_fee_outputs = fees;
        Ok(enriched)
    }

    /// Lists a new offer. Returns it with the token that cancels it.
    pub fn create_p2p_offer(&self, request: CreateOfferRequest) -> Result<(EnrichedOffer, String)> {
        let oracle = self.prices.oracle(&request.oracle_public_key)?;
        let maker_address = request.maker_address.trim().to_string();
        self.locking_bytecode_of(&maker_address)?;
        let maker_key = compressed_key(&request.maker_mutual_redeem_public_key)?;
        // The comparisons are written so that NaN fails them.
        if !(request.collateral_bch > 0.0005 && request.collateral_bch.is_finite()) {
            bail!("collateralBch must be greater than 0.0005 BCH.");
        }
        let (shortest, longest) = (
            oracle.minimum_duration_in_seconds,
            oracle.maximum_duration_in_seconds,
        );
        let duration = number::round(request.duration_in_seconds) as i64;
        if !(shortest..=longest).contains(&duration) {
            bail!("Duration must be between {shortest}s and {longest}s.");
        }
        let (low, high) = (
            request.low_liquidation_price_multiplier,
            request.high_liquidation_price_multiplier,
        );
        if !(low > 0.05 && low < 0.99) {
            bail!("lowLiquidationPriceMultiplier must be between 0.05 and 0.99.");
        }
        if !(high > 1.01 && high <= 20.0) {
            bail!("highLiquidationPriceMultiplier must be between 1.01 and 20.");
        }
        let premium = number::round(request.maker_premium_bps.unwrap_or_default());
        if !(-500.0..=500.0).contains(&premium) {
            bail!("makerPremiumBps must be between -500 and +500 bps.");
        }
        let now = self.now_ms();
        let open_for = request.expires_in_seconds.unwrap_or(DAY as f64);
        let expires_at = now + (open_for.clamp(300.0, 7.0 * DAY as f64) * 1_000.0) as i64;
        // Taken in the last moment, it still has to mature within the oracle's life.
        oracle.check_maturity(expires_at.div_euclid(1_000) + duration)?;

        let offer = P2pOffer {
            id: format!("optn_{}", random_hex(6)),
            oracle_public_key: oracle.public_key.clone(),
            unit_code: oracle.unit_code.clone(),
            maker_side: request.maker_side,
            taker_side: other_side(request.maker_side),
            mode: request.mode,
            maker_address,
            maker_mutual_redeem_public_key: maker_key,
            collateral_bch: request.collateral_bch,
            low_liquidation_price_multiplier: low,
            high_liquidation_price_multiplier: high,
            duration_in_seconds: duration,
            maker_premium_bps: premium as i64,
            // Always on: the only way out if the oracle stops signing.
            enable_mutual_redemption: true,
            status: P2pStatus::Open,
            created_at: now,
            expires_at,
            matched_contract_address: None,
        };
        if let Some(tick) = self.prices.tick(&offer.oracle_public_key) {
            self.check_size(&offer.terms().economy(oracle, tick.price_value))?;
        }
        let enriched = self.enrich(&offer)?;
        let cancel_token = random_hex(24);
        self.save_p2p_offer(StoredP2pOffer {
            offer,
            cancel_token: cancel_token.clone(),
        })?;
        self.publish(json!({"type": "offer_created", "offer": enriched}));
        Ok((enriched, cancel_token))
    }

    fn save_p2p_offer(&self, offer: StoredP2pOffer) -> Result<()> {
        self.store.save(Changes {
            p2p_offers: vec![offer],
            ..Changes::default()
        })
    }

    /// Open offers, newest first.
    pub fn open_p2p_offers(&self, filter: &OfferFilter) -> Vec<EnrichedOffer> {
        let now = self.now_ms();
        let is = |wanted: &Option<String>, value: &str| {
            wanted
                .as_ref()
                .is_none_or(|wanted| wanted.eq_ignore_ascii_case(value))
        };
        let mut offers = self.store.p2p_offers();
        offers.retain(|stored| {
            let offer = &stored.offer;
            offer.status == P2pStatus::Open
                && offer.expires_at > now
                && is(&filter.oracle_public_key, &offer.oracle_public_key)
                && is(&filter.taker_side, offer.taker_side.as_str())
                && is(&filter.mode, offer.mode.as_str())
        });
        offers.sort_by_key(|stored| std::cmp::Reverse(stored.offer.created_at));
        let enriched = offers.iter().map(|stored| self.enrich(&stored.offer));
        // Offers on an oracle that is no longer listed cannot be taken.
        enriched.filter_map(Result::ok).collect()
    }

    fn open_p2p_offer(&self, id: &str) -> Result<StoredP2pOffer> {
        let Some(stored) = self.store.p2p_offer(id) else {
            bail!("Offer not found: {id}");
        };
        if stored.offer.status != P2pStatus::Open {
            bail!("Offer {id} is already {}.", stored.offer.status.as_str());
        }
        Ok((*stored).clone())
    }

    fn lock_p2p_offer(&self, id: &str) -> Result<tokio::sync::OwnedMutexGuard<()>> {
        self.locks
            .try_lock(&format!("offer:{id}"))
            .ok_or_else(|| Error::new(format!("Offer {id} is currently being matched.")))
    }

    pub fn cancel_p2p_offer(&self, id: &str, request: &CancelRequest) -> Result<()> {
        let _lock = self.lock_p2p_offer(id)?;
        let mut stored = self.open_p2p_offer(id)?;
        if let Some(signature) = &request.signature {
            let key = &stored.offer.maker_mutual_redeem_public_key;
            if !verify_digest_signature(&cancel_offer_digest(id), key, signature.trim()) {
                bail!("Invalid cancel signature.");
            }
        } else {
            let token = request.cancel_token.as_deref().unwrap_or_default();
            if !same_secret(&stored.cancel_token, token) {
                bail!("Invalid cancel token.");
            }
        }
        stored.offer.status = P2pStatus::Cancelled;
        self.save_p2p_offer(stored)?;
        self.publish(json!({"type": "offer_cancelled", "offerId": id}));
        Ok(())
    }

    /// Creates the contract of an offer and its taker.
    pub async fn take_p2p_offer(&self, id: &str, request: TakeRequest) -> Result<Contract> {
        let _lock = self.lock_p2p_offer(id)?;
        let mut stored = self.open_p2p_offer(id)?;
        if stored.offer.expires_at <= self.now_ms() {
            stored.offer.status = P2pStatus::Expired;
            self.save_p2p_offer(stored)?;
            bail!("Offer {id} has expired.");
        }
        let taker_address = request.taker_address.trim().to_string();
        self.locking_bytecode_of(&taker_address)?;
        let taker_key = compressed_key(&request.taker_mutual_redeem_public_key)?;
        let offer = &stored.offer;
        let (oracle, tick) = self
            .start_oracle(&offer.oracle_public_key, offer.duration_in_seconds)
            .await?;
        let economy = offer.terms().economy(oracle, tick.price_value);
        self.check_size(&economy)?;
        let maker = (
            offer.maker_address.clone(),
            offer.maker_mutual_redeem_public_key.clone(),
        );
        let taker = (taker_address, taker_key);
        let (short, long) = match offer.maker_side {
            Side::Short => (maker, taker),
            Side::Long => (taker, maker),
        };
        let contract = self.new_contract(NewContract {
            offer_id: offer.id.clone(),
            unit_code: oracle.unit_code.clone(),
            oracle_public_key: oracle.public_key.clone(),
            attestation_scaling: oracle.attestation_scaling,
            mode: offer.mode,
            maker_side: offer.maker_side,
            short_payout_address: short.0,
            long_payout_address: long.0,
            short_public_key: short.1,
            long_public_key: long.1,
            enable_mutual_redemption: offer.enable_mutual_redemption,
            nominal_units: economy.nominal_units,
            maturity_timestamp: tick.message_timestamp + offer.duration_in_seconds,
            start: signed_price(&tick),
            low_multiplier: offer.low_liquidation_price_multiplier,
            high_multiplier: offer.high_liquidation_price_multiplier,
            maker_premium_bps: offer.maker_premium_bps,
            premium_satoshis: None,
            bch_usd_price: self.prices.bch_usd(),
        })?;

        let _book = self.book.lock().unwrap();
        if self.is_contract_in_use(&contract.contract_address) {
            bail!(
                "You already opened this same contract at this price. Try again in about a minute."
            );
        }
        stored.offer.status = P2pStatus::Matched;
        stored.offer.matched_contract_address = Some(contract.contract_address.clone());
        self.store.save(Changes {
            p2p_offers: vec![stored],
            contracts: vec![contract.clone()],
            ..Changes::default()
        })?;
        self.publish(json!({"type": "offer_matched", "offerId": id, "contract": contract}));
        Ok(contract)
    }

    /// Compiles a contract with this server's fees. Nothing is stored.
    pub fn new_contract(&self, terms: NewContract) -> Result<Contract> {
        create_contract(
            &terms,
            &self.config.fees,
            self.config.network,
            self.now_ms(),
        )
    }

    /// The oracle and price a new contract starts on: the first oracle of the
    /// offer's currency, in catalog order, whose newest price is fresh, passes
    /// the independent check and leaves room for the contract. The contract is
    /// then bound to that oracle.
    async fn start_oracle(
        &self,
        oracle_public_key: &str,
        duration: i64,
    ) -> Result<(&Oracle, PriceTick)> {
        let unit = &self.prices.oracle(oracle_public_key)?.unit_code;
        let mut failures = Vec::new();
        for oracle in self.prices.catalog.iter().filter(|o| o.unit_code == *unit) {
            match self.start_price(oracle, duration).await {
                Ok(tick) => return Ok((oracle, tick)),
                Err(reason) => {
                    let key = &oracle.public_key[..10];
                    failures.push(format!("{unit} oracle {key}…: {reason}"));
                }
            }
        }
        bail!(
            "No {unit} oracle can open this contract; refusing to open on a stale price. {}",
            failures.join("; ")
        )
    }

    async fn start_price(&self, oracle: &Oracle, duration: i64) -> Result<PriceTick> {
        let tick = self.fresh_tick(oracle).await?;
        if tick.message_timestamp - self.now_seconds() > MAX_CLOCK_LEAD_SECONDS {
            bail!("price is timestamped in the future");
        }
        oracle.check_maturity(tick.message_timestamp + duration)?;
        self.guard
            .check(&oracle.unit_code, tick.human_price, self.now_ms())?;
        Ok(tick)
    }

    /// The newest price, unless the oracle fell behind.
    pub async fn fresh_tick(&self, oracle: &Oracle) -> Result<PriceTick> {
        let tick = self.prices.latest_tick(oracle).await?;
        self.check_age(oracle, &tick)?;
        Ok(tick)
    }

    pub fn check_age(&self, oracle: &Oracle, tick: &PriceTick) -> Result<()> {
        let age = self.now_seconds() - tick.message_timestamp;
        let limit = MAX_START_AGE_PERIODS * oracle.attestation_period_ms / 1_000;
        if age > limit {
            bail!(
                "the {} price is {age}s old (limit {limit}s); try again shortly",
                oracle.unit_code
            );
        }
        Ok(())
    }
}

pub fn signed_price(tick: &PriceTick) -> SignedPrice {
    SignedPrice {
        message_hex: tick.raw_message_hex.clone(),
        signature_hex: tick.signature_hex.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{sign_price, taken_by, World, START, WEEK};
    use optn_core::crypto::Key;
    use optn_core::types::ContractStatus;

    async fn take(world: &World, id: &str) -> Result<Contract> {
        world.app.take_p2p_offer(id, taken_by(&world.long)).await
    }

    fn open_offers(world: &World) -> Vec<String> {
        let offers = world.app.open_p2p_offers(&OfferFilter::default());
        offers.into_iter().map(|offer| offer.offer.id).collect()
    }

    #[tokio::test]
    async fn an_offer_that_is_taken_becomes_a_contract() {
        let world = World::new(&[]);
        let (offer, _) = world.app.create_p2p_offer(world.hedge_offer()).unwrap();
        let id = offer.offer.id.clone();
        assert_eq!(open_offers(&world), [id.as_str()]);
        assert_eq!(offer.estimated_start_price, Some(40_000));
        assert_eq!(offer.offer.expires_at, world.now() + DAY * 1_000);

        let contract = take(&world, &id).await.unwrap();
        assert!(contract.contract_address.starts_with("bchtest:p"));
        assert_eq!(contract.status, ContractStatus::AwaitingFunding);
        assert_eq!(contract.start_price, 40_000);
        assert_eq!(contract.low_liquidation_price, 30_000);
        assert_eq!(contract.maturity_timestamp, START + WEEK);
        assert_eq!(contract.short_payout_address, world.short.address());
        assert_eq!(contract.long_payout_address, world.long.address());
        let fees = contract.dev_fee_outputs.iter().map(|fee| fee.id.as_str());
        let fees: Vec<_> = fees.collect();
        assert_eq!(fees, ["settlement-fee-1", "settlement-fee-2"]);
        let estimate = offer.estimated_maker_input_satoshis;
        assert_eq!(estimate, Some(contract.short_input_satoshis));

        assert_eq!(world.contract(&contract.contract_address), contract);
        assert!(open_offers(&world).is_empty());
        let stored = world.app.store.p2p_offer(&id).unwrap();
        assert_eq!(stored.offer.status, P2pStatus::Matched);
        let address = stored.offer.matched_contract_address.clone();
        assert_eq!(address, Some(contract.contract_address));
        let refused = take(&world, &id).await.unwrap_err().to_string();
        assert!(refused.contains("already matched"), "{refused}");
    }

    #[tokio::test]
    async fn the_same_contract_twice_waits_for_the_next_price() {
        let world = World::new(&[]);
        let create = || world.app.create_p2p_offer(world.hedge_offer()).unwrap().0;
        let (first, second) = (create().offer.id, create().offer.id);
        let contract = take(&world, &first).await.unwrap();
        let refused = take(&world, &second).await.unwrap_err().to_string();
        assert!(refused.contains("already opened this same contract"));
        assert_eq!(open_offers(&world), [second.as_str()]);
        world.next_price(40_000);
        let next = take(&world, &second).await.unwrap();
        assert_ne!(next.contract_address, contract.contract_address);
    }

    #[test]
    fn terms_outside_the_limits_are_refused() {
        let world = World::new(&[]);
        let accepted = |change: &dyn Fn(&mut CreateOfferRequest)| {
            let mut request = world.hedge_offer();
            change(&mut request);
            world.app.create_p2p_offer(request).is_ok()
        };
        let (no, yes) = (false, true);
        for (value, expected) in [(0.0005, no), (0.00050001, yes), (f64::INFINITY, no)] {
            assert_eq!(accepted(&|r| r.collateral_bch = value), expected, "{value}");
        }
        for (value, expected) in [(0.05, no), (0.051, yes), (0.989, yes), (0.99, no)] {
            let low = accepted(&|r| r.low_liquidation_price_multiplier = value);
            assert_eq!(low, expected, "{value}");
        }
        for (value, expected) in [(1.01, no), (1.02, yes), (20.0, yes), (20.01, no)] {
            let high = accepted(&|r| r.high_liquidation_price_multiplier = value);
            assert_eq!(high, expected, "{value}");
        }
        for (value, expected) in [(-501.0, no), (-500.0, yes), (500.0, yes), (501.0, no)] {
            let premium = accepted(&|r| r.maker_premium_bps = Some(value));
            assert_eq!(premium, expected, "{value}");
        }
        let oracle = &world.app.prices.catalog[0];
        let (shortest, longest) = (
            oracle.minimum_duration_in_seconds as f64,
            oracle.maximum_duration_in_seconds as f64,
        );
        for (value, expected) in [
            (shortest - 1.0, no),
            (shortest, yes),
            (longest, yes),
            (longest + 1.0, no),
        ] {
            let duration = accepted(&|r| r.duration_in_seconds = value);
            assert_eq!(duration, expected, "{value}");
        }
        let nan = f64::NAN;
        assert!(!accepted(&|r| r.collateral_bch = nan));
        assert!(!accepted(&|r| r.low_liquidation_price_multiplier = nan));
        assert!(!accepted(&|r| r.high_liquidation_price_multiplier = nan));
        assert!(!accepted(&|r| r.maker_premium_bps = Some(nan)));
        assert!(!accepted(&|r| r.duration_in_seconds = nan));
        let mainnet = |r: &mut CreateOfferRequest| {
            r.maker_address = r.maker_address.replace("bchtest", "bitcoincash");
        };
        assert!(!accepted(&mainnet));
        assert!(!accepted(
            &|r| r.maker_mutual_redeem_public_key = "02".into()
        ));
        assert!(!accepted(
            &|r| r.oracle_public_key = world.short.public_key()
        ));
    }

    /// A lot is ten dollars, also where the oracle signs prices in another currency.
    #[tokio::test]
    async fn no_contract_is_larger_than_the_largest_order() {
        let world = World::new(&[("MAX_ORDER_LOTS", "10")]);
        let post = |oracle: &str, bch: f64| {
            let mut request = world.hedge_offer();
            request.oracle_public_key = oracle.into();
            request.collateral_bch = bch;
            world.app.create_p2p_offer(request)
        };
        let dollar = world.oracle.public_key_hex();
        let euro = world.app.prices.oracle_for_unit("EUR").unwrap();
        let price = sign_price(&world.oracle, START + 1, 1, 32_000);
        world.app.prices.seed(&euro.public_key, &[price]);
        // One BCH is 400 dollars or 320 euros, and the size goes in steps of one cent.
        for oracle in [&dollar, &euro.public_key] {
            post(oracle, 0.25).unwrap();
            let refused = post(oracle, 0.25003).unwrap_err().to_string();
            assert!(refused.contains("at most 100 USD"), "{refused}");
        }
        // It is measured again when somebody takes the offer.
        let [first, second] = [(); 2].map(|()| post(&dollar, 0.25).unwrap().0.offer.id);
        let take = async |id: &str| {
            let taken = world.app.take_p2p_offer(id, taken_by(&world.long)).await;
            taken.map(|contract| contract.nominal_units)
        };
        world.next_price(40_001);
        let refused = take(&first).await.unwrap_err().to_string();
        assert!(refused.contains("at most 100 USD"), "{refused}");
        world.next_price(40_000);
        assert_eq!(take(&second).await, Ok(10_000.0));
    }

    /// The further away the low limit is, the more the long side locks for the same hedge.
    #[tokio::test]
    async fn a_contract_holds_at_most_twice_the_largest_order() {
        let world = World::new(&[("MAX_ORDER_LOTS", "10")]);
        // One BCH is 400 dollars.
        for (low, bch, is_accepted) in [
            (0.5, 0.25, true),
            (0.49, 0.255, true),
            (0.49, 0.2551, false),
            (0.25, 0.375, true),
            (0.25, 0.3751, false),
            (0.0501, 4.73, false),
        ] {
            let mut request = world.hedge_offer();
            request.maker_side = Side::Long;
            request.maker_address = world.long.address();
            request.maker_mutual_redeem_public_key = world.long.public_key();
            request.low_liquidation_price_multiplier = low;
            request.collateral_bch = bch;
            let posted = world.app.create_p2p_offer(request);
            let refusal = posted.err().map(|error| error.to_string());
            assert_eq!(refusal.is_none(), is_accepted, "{low} {bch}: {refusal:?}");
            let reason = refusal.unwrap_or("twice as much".into());
            assert!(reason.contains("twice as much"), "{reason}");
        }
    }

    /// Taken in its last second, a contract still has to end three days before the oracle.
    #[test]
    fn no_contract_outlives_its_oracle() {
        let (open_for, shortest) = (DAY, 7_200);
        let last = START + 30 + open_for + shortest + 3 * DAY;
        for (ending, expected) in [(last, true), (last - 1, false)] {
            let world = World::new(&[("OPTN_ORACLE_ENDING_TIMESTAMP", &ending.to_string())]);
            let mut request = world.hedge_offer();
            request.duration_in_seconds = shortest as f64;
            let created = world.app.create_p2p_offer(request);
            assert_eq!(created.is_ok(), expected, "{ending}");
        }
    }

    #[tokio::test]
    async fn no_contract_starts_on_an_old_price_or_one_from_the_future() {
        let world = World::new(&[]);
        let (offer, _) = world.app.create_p2p_offer(world.hedge_offer()).unwrap();
        let id = offer.offer.id;
        world.set_clock((START + 121) * 1_000);
        let refused = take(&world, &id).await.unwrap_err().to_string();
        assert!(refused.contains("121s old (limit 120s)"), "{refused}");
        world.set_clock((START - 121) * 1_000);
        let refused = take(&world, &id).await.unwrap_err().to_string();
        assert!(refused.contains("in the future"), "{refused}");
        world.set_clock((START - 120) * 1_000);
        assert!(take(&world, &id).await.is_ok());

        let world = World::new(&[]);
        let (offer, _) = world.app.create_p2p_offer(world.hedge_offer()).unwrap();
        world.set_clock((START + 120) * 1_000);
        assert!(take(&world, &offer.offer.id).await.is_ok());
    }

    #[tokio::test]
    async fn the_first_oracle_with_a_fresh_price_opens_the_contract() {
        let keys = [7, 8].map(|byte| Key::from_secret(&[byte; 32]).unwrap());
        let list = keys.each_ref().map(Key::public_key_hex);
        let world = World::new(&[("OPTN_ORACLE_PUBLIC_KEYS", &list.join(","))]);
        let public = world.app.prices.catalog[2].clone();
        assert_eq!(public.unit_code, "USD");
        let seed = |key: &Key, minute: i64| {
            let price = sign_price(key, START + minute * 60, 100 + minute, 40_000);
            world.app.prices.seed(&key.public_key_hex(), &[price]);
        };
        let offer = || {
            let mut request = world.hedge_offer();
            // The maker chose the last one of the list; the order decides.
            request.oracle_public_key = public.public_key.clone();
            world.app.create_p2p_offer(request).unwrap().0.offer.id
        };
        let oracle_of = |contract: Contract| contract.oracle_public_key;

        seed(&keys[1], 0);
        let first = take(&world, &offer()).await.unwrap();
        assert_eq!(oracle_of(first), list[0]);
        world.set_clock((START + 240) * 1_000);
        seed(&keys[1], 3);
        let second = take(&world, &offer()).await.unwrap();
        assert_eq!(oracle_of(second), list[1]);
        world.set_clock((START + 600) * 1_000);
        let refused = take(&world, &offer()).await.unwrap_err().to_string();
        assert!(refused.contains("No USD oracle can open"), "{refused}");
        assert_eq!(refused.matches("USD oracle 0").count(), 3, "{refused}");
    }

    #[tokio::test]
    async fn contracts_pause_when_chainlink_shows_another_price() {
        let world = World::new(&[("CHAINLINK_BSC_RPC_URLS", "https://node")]);
        let (offer, _) = world.app.create_p2p_offer(world.hedge_offer()).unwrap();
        let id = offer.offer.id;
        assert!(take(&world, &id).await.is_err());
        world.chainlink_reports(500).await;
        let refused = take(&world, &id).await.unwrap_err().to_string();
        assert!(refused.contains("Chainlink"), "{refused}");
        assert_eq!(open_offers(&world), [id.as_str()]);
        world.chainlink_reports(400).await;
        assert!(take(&world, &id).await.is_ok());
    }

    #[test]
    fn without_a_price_an_offer_has_no_estimate() {
        let world = World::new(&[]);
        let euro = world.app.prices.oracle_for_unit("EUR").unwrap();
        let mut request = world.hedge_offer();
        request.oracle_public_key = euro.public_key.clone();
        let (offer, _) = world.app.create_p2p_offer(request).unwrap();
        let json = serde_json::to_value(&offer).unwrap();
        for estimate in ["estimatedStartPrice", "estimatedMakerInputSatoshis"] {
            assert!(json[estimate].is_null() && json.get(estimate).is_some());
        }
        assert!(offer.dev_fee_outputs.is_empty());
    }

    #[tokio::test]
    async fn a_premium_that_eats_up_a_side_is_refused() {
        let world = World::new(&[]);
        let offer = |premium| {
            let mut request = world.hedge_offer();
            request.low_liquidation_price_multiplier = 0.98;
            request.maker_premium_bps = Some(premium);
            world.app.create_p2p_offer(request).unwrap().0.offer.id
        };
        let refused = take(&world, &offer(-500.0)).await.unwrap_err().to_string();
        assert!(refused.contains("dust"), "{refused}");
        assert!(take(&world, &offer(0.0)).await.is_ok());
    }

    #[tokio::test]
    async fn only_the_maker_cancels() {
        let world = World::new(&[]);
        let create = || {
            let (offer, token) = world.app.create_p2p_offer(world.hedge_offer()).unwrap();
            (offer.offer.id, token)
        };
        let with_token = |token: &str| CancelRequest {
            cancel_token: Some(token.into()),
            signature: None,
        };
        let with_signature = |signature: String| CancelRequest {
            cancel_token: None,
            signature: Some(signature),
        };
        let cancel = |id: &str, request| world.app.cancel_p2p_offer(id, &request);

        let (id, token) = create();
        assert!(cancel(&id, CancelRequest::default()).is_err());
        assert!(cancel(&id, with_token("")).is_err());
        assert!(cancel(&id, with_token(&token[1..])).is_err());
        assert!(cancel(&id, with_token(&token.replace(&token[..1], "x"))).is_err());
        cancel(&id, with_token(&token)).unwrap();
        let refused = cancel(&id, with_token(&token)).unwrap_err().to_string();
        assert!(refused.contains("already cancelled"), "{refused}");
        assert!(take(&world, &id).await.is_err());

        let (id, _) = create();
        let digest = cancel_offer_digest(&id);
        let other_offer = cancel_offer_digest(&create().0);
        assert!(cancel(&id, with_signature(world.long.sign(&digest))).is_err());
        assert!(cancel(&id, with_signature(world.short.sign(&other_offer))).is_err());
        cancel(&id, with_signature(world.short.sign(&digest))).unwrap();
        let (id, _) = create();
        let ecdsa = world.short.key.sign_digest_der(&cancel_offer_digest(&id));
        cancel(&id, with_signature(hex::encode(ecdsa))).unwrap();
        assert!(cancel("optn_none", CancelRequest::default()).is_err());
    }

    #[tokio::test]
    async fn an_offer_expires_at_its_time() {
        let world = World::new(&[]);
        let create = |seconds| {
            let mut request = world.hedge_offer();
            request.expires_in_seconds = Some(seconds);
            world.app.create_p2p_offer(request).unwrap().0.offer
        };
        let created = world.now();
        assert_eq!(create(1.0).expires_at, created + 300_000);
        assert_eq!(create(1e9).expires_at, created + 7 * DAY * 1_000);

        let id = create(300.0).id;
        world.price_at(START + 300, 40_000);
        world.set_clock(created + 300_000 - 1);
        assert_eq!(open_offers(&world).len(), 3);
        world.set_clock(created + 300_000);
        assert_eq!(open_offers(&world).len(), 1);
        let refused = take(&world, &id).await.unwrap_err().to_string();
        assert!(refused.contains("has expired"), "{refused}");
        let stored = world.app.store.p2p_offer(&id).unwrap();
        assert_eq!(stored.offer.status, P2pStatus::Expired);
    }

    #[test]
    fn the_list_can_be_narrowed_down() {
        let world = World::new(&[]);
        let create = |side, mode| {
            let mut request = world.hedge_offer();
            (request.maker_side, request.mode) = (side, mode);
            world.advance(1);
            world.app.create_p2p_offer(request).unwrap().0.offer.id
        };
        let hedge = create(Side::Short, Mode::Hedge);
        let long = create(Side::Long, Mode::Long);
        let ids = |filter: OfferFilter| -> Vec<String> {
            let offers = world.app.open_p2p_offers(&filter);
            offers.into_iter().map(|offer| offer.offer.id).collect()
        };
        assert_eq!(ids(OfferFilter::default()), [long.clone(), hedge.clone()]);
        let text = |text: &str| Some(text.to_string());
        let filter = OfferFilter {
            taker_side: text("LONG"),
            ..OfferFilter::default()
        };
        assert_eq!(ids(filter), [hedge]);
        let filter = OfferFilter {
            mode: text("long"),
            oracle_public_key: text(&world.oracle.public_key_hex()),
            ..OfferFilter::default()
        };
        assert_eq!(ids(filter), [long]);
        let filter = OfferFilter {
            oracle_public_key: text("02"),
            ..OfferFilter::default()
        };
        assert!(ids(filter).is_empty());
    }
}
