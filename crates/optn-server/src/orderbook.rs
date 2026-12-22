//! The peer-to-peer book: offers with terms the maker chose freely. Taking one
//! creates a contract at the oracle's newest signed price.

use crate::app::App;
use crate::records::{P2pOffer, P2pStatus, StoredP2pOffer};
use crate::store::Changes;
use optn_core::anyhedge::{create_contract, fee_records, NewContract};
use optn_core::crypto::{parse_public_key, sha256, verify_digest_signature};
use optn_core::economy::{economy_from_collateral, Economy, EconomyRequest};
use optn_core::fees::{fee_outputs, FeeBasis};
use optn_core::number;
use optn_core::oracle::{Oracle, SignedPrice};
use optn_core::types::{other_side, Contract, FeeOutputRecord, Mode, PriceTick, Side};
use optn_core::{bail, Error, Result};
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

pub fn cancel_message_digest(offer_id: &str) -> [u8; 32] {
    sha256(format!("OPTN-HEDGE-CANCEL-OFFER:{offer_id}").as_bytes())
}

/// Compares every byte, so the time taken says nothing about the token.
fn same_secret(a: &str, b: &str) -> bool {
    let differences = a
        .bytes()
        .zip(b.bytes())
        .fold(0, |sum, (x, y)| sum | (x ^ y));
    a.len() == b.len() && differences == 0
}

fn economy(offer: &P2pOffer, oracle: &Oracle, start_price: i64) -> Economy {
    economy_from_collateral(&EconomyRequest {
        start_price: start_price as f64,
        mode: offer.mode,
        side: offer.maker_side,
        collateral_bch: offer.collateral_bch,
        low_multiplier: offer.low_liquidation_price_multiplier,
        high_multiplier: offer.high_liquidation_price_multiplier,
        minimum_nominal_units: oracle.minimum_nominal_units as f64,
        maximum_nominal_units: oracle.maximum_nominal_units as f64,
    })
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
        let economy = economy(offer, oracle, tick.price_value);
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
            if !verify_digest_signature(&cancel_message_digest(id), key, signature.trim()) {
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
            nominal_units: economy(offer, oracle, tick.price_value).nominal_units,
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
        let age = self.now_seconds() - tick.message_timestamp;
        let limit = MAX_START_AGE_PERIODS * oracle.attestation_period_ms / 1_000;
        if age > limit {
            bail!(
                "the {} price is {age}s old (limit {limit}s); try again shortly",
                oracle.unit_code
            );
        }
        Ok(tick)
    }
}

pub fn signed_price(tick: &PriceTick) -> SignedPrice {
    SignedPrice {
        message_hex: tick.raw_message_hex.clone(),
        signature_hex: tick.signature_hex.clone(),
    }
}
