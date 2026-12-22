//! Price oracles: the public keys contracts can settle on, the 16-byte price
//! message, and the check that the oracle signed it.

use crate::crypto::{parse_public_key, sha256, verify_schnorr};
use crate::{bail, number, Result};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Oracle {
    pub public_key: String,
    pub unit_code: String,
    pub unit_name: String,
    pub pair_label: String,
    pub attestation_scaling: i64,
    pub attestation_period_ms: i64,
    pub minimum_nominal_units: i64,
    pub maximum_nominal_units: i64,
    pub minimum_duration_in_seconds: i64,
    pub maximum_duration_in_seconds: i64,
    #[serde(serialize_with = "number::serialize")]
    pub minimum_low_liquidation_price_multiplier: f64,
    #[serde(serialize_with = "number::serialize")]
    pub maximum_low_liquidation_price_multiplier: f64,
    #[serde(serialize_with = "number::serialize")]
    pub minimum_high_liquidation_price_multiplier: f64,
    #[serde(serialize_with = "number::serialize")]
    pub maximum_high_liquidation_price_multiplier: f64,
    #[serde(serialize_with = "number::serialize")]
    pub hedge_fixed_high_liquidation_price_multiplier: f64,
    /// Until when the operator has committed to sign prices.
    pub ending_timestamp: i64,
}

/// Public key, unit code, unit name, attestation scaling, largest nominal, end of signing.
type CatalogRow = (&'static str, &'static str, &'static str, i64, i64, i64);

const CATALOG: [CatalogRow; 9] = [
    (
        "02d09db08af1ff4e8453919cc866a4be427d7bfe18f2c05e5444c196fcf6fd2818",
        "USD",
        "US Dollar",
        100,
        66_000_000,
        1_839_412_800,
    ),
    (
        "02bb9b3324df889a66a57bc890b3452b84a2a74ba753f8842b06bba03e0fa0dfc5",
        "EUR",
        "Euro",
        100,
        42_000_000,
        1_839_412_800,
    ),
    (
        "030654b9598186fe4bc9e1b0490c6b85b13991cdb9a7afa34af1bbeee22a35487a",
        "CNY",
        "Chinese Yuan",
        100,
        320_000_000,
        1_800_014_400,
    ),
    (
        "021f8338ccd45a7790025de198a266f252ac43c95bf81d2469feff110beeac89dd",
        "XAU",
        "Gold",
        100_000,
        16_000_000,
        1_800_014_400,
    ),
    (
        "02712c349ebb7555b17bdbbe9f7aad5a337fa4179d0680eec3f6c8d77bac9cfa79",
        "XAG",
        "Silver",
        1_000,
        14_000_000,
        1_800_014_400,
    ),
    (
        "0245a107de5c6aabc9e7b976f26625b01474f90d1a7d11c180bec990b6938e731e",
        "BTC",
        "Bitcoin",
        1_000_000,
        4_400_000,
        1_839_412_800,
    ),
    (
        "038ab22e37cf020f6bbef40111ddc51083a936f0821de56ac01f799cf15b87904d",
        "ETH",
        "Ethereum",
        100_000,
        14_000_000,
        1_800_014_400,
    ),
    (
        "02e82ad82eb88fcdfd02fd5e2e0a67bc6ef4139bbcb63ce0b107a7604deb9f7ce1",
        "INR",
        "Indian Rupee",
        1,
        36_000_000,
        1_800_014_400,
    ),
    (
        "02891f242b141f43f0c983ad00a1bebb3578f092d7c7051c5b4415cf80ff609f90",
        "PHP",
        "Philippine Peso",
        1,
        36_000_000,
        1_800_014_400,
    ),
];

fn entry(row: &CatalogRow) -> Oracle {
    let &(public_key, unit, name, scaling, maximum_nominal_units, ending_timestamp) = row;
    let (maximum_low, minimum_high) = if unit == "USD" {
        (0.871_299_871_299_9, 1.147_710_487_444_609)
    } else {
        (0.8, 1.25)
    };
    Oracle {
        public_key: public_key.into(),
        unit_code: unit.into(),
        unit_name: name.into(),
        pair_label: format!("BCH / {unit}"),
        attestation_scaling: scaling,
        attestation_period_ms: 60_000,
        minimum_nominal_units: 100,
        maximum_nominal_units,
        minimum_duration_in_seconds: 7_200,
        maximum_duration_in_seconds: 16_416_000,
        minimum_low_liquidation_price_multiplier: 0.165,
        maximum_low_liquidation_price_multiplier: maximum_low,
        minimum_high_liquidation_price_multiplier: minimum_high,
        maximum_high_liquidation_price_multiplier: 6.0,
        hedge_fixed_high_liquidation_price_multiplier: 10.0,
        ending_timestamp,
    }
}

/// The public oracles, USD first.
pub fn public_oracles() -> Vec<Oracle> {
    CATALOG.iter().map(entry).collect()
}

/// The catalog a server offers: its own USD oracle keys in the order given, then the public ones.
pub fn catalog_with(own_usd_keys: &[String], ending_timestamp: i64) -> Result<Vec<Oracle>> {
    let public = public_oracles();
    let mut catalog: Vec<Oracle> = Vec::new();
    for raw in own_usd_keys {
        let public_key = raw.trim().to_ascii_lowercase();
        if parse_public_key(&public_key).is_err() {
            bail!("Invalid OPTN oracle public key: {raw}");
        }
        // Two signers with one key could sign two prices under one sequence.
        if catalog
            .iter()
            .chain(&public)
            .any(|oracle| oracle.public_key == public_key)
        {
            bail!("Duplicate oracle public key: {raw}");
        }
        catalog.push(Oracle {
            public_key,
            ending_timestamp,
            ..entry(&CATALOG[0])
        });
    }
    catalog.extend(public);
    Ok(catalog)
}

/// Kept free between a contract's maturity and the end of the oracle's
/// commitment: maturing needs a price signed at or after maturity.
pub const ENDING_SAFETY_MARGIN_SECONDS: i64 = 3 * 86_400;

impl Oracle {
    pub fn latest_safe_maturity(&self) -> i64 {
        self.ending_timestamp - ENDING_SAFETY_MARGIN_SECONDS
    }

    pub fn check_maturity(&self, maturity_timestamp: i64) -> Result<()> {
        let latest = self.latest_safe_maturity();
        if maturity_timestamp > latest {
            bail!(
                "{} oracle stops signing at {}; contract maturity must be on or before {}.",
                self.unit_code,
                iso_time(self.ending_timestamp),
                iso_time(latest)
            );
        }
        Ok(())
    }

    /// Whether the shortest contract started now could still settle.
    pub fn is_open_for_new_contracts(&self, now_seconds: i64) -> bool {
        now_seconds + self.minimum_duration_in_seconds <= self.latest_safe_maturity()
    }
}

/// Unix seconds as `2028-04-15T00:00:00.000Z`.
pub fn iso_time(unix_seconds: i64) -> String {
    let (days, seconds) = (
        unix_seconds.div_euclid(86_400),
        unix_seconds.rem_euclid(86_400),
    );
    // Days to civil date (proleptic Gregorian), counting years from March.
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.000Z",
        seconds / 3_600,
        seconds / 60 % 60,
        seconds % 60
    )
}

// ---------------------------------------------------------------------------
// Price messages

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PriceMessage {
    pub timestamp: i64,
    pub message_sequence: i64,
    pub price_sequence: i64,
    pub price: i64,
}

/// Reads a price message: four little-endian 32-bit numbers (time, message
/// sequence, price sequence, price). Other kinds of message have a price
/// sequence of zero or less.
pub fn parse_price_message(message_hex: &str) -> Result<PriceMessage> {
    let bytes: Option<[u8; 16]> = hex::decode(message_hex.trim())
        .ok()
        .and_then(|bytes| bytes.try_into().ok());
    let Some(bytes) = bytes else {
        bail!("Invalid 16-byte PriceOracle message hex: {message_hex}");
    };
    let word = |at: usize| [bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]];
    let (price_sequence, price) = (i32::from_le_bytes(word(8)), i32::from_le_bytes(word(12)));
    if price_sequence <= 0 {
        bail!("Expected positive priceSequence in price message, got {price_sequence}");
    }
    if price <= 0 {
        bail!("Expected positive priceValue, got {price}");
    }
    Ok(PriceMessage {
        timestamp: i64::from(u32::from_le_bytes(word(0))),
        message_sequence: i64::from(u32::from_le_bytes(word(4))),
        price_sequence: i64::from(price_sequence),
        price: i64::from(price),
    })
}

/// A price message with the oracle's signature over it, both in hex.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignedPrice {
    pub message_hex: String,
    pub signature_hex: String,
}

impl SignedPrice {
    /// Whether `oracle_public_key` signed the message, the way the contracts check it.
    pub fn is_signed_by(&self, oracle_public_key: &str) -> bool {
        let (Ok(key), Ok(message), Ok(signature)) = (
            parse_public_key(oracle_public_key),
            hex::decode(&self.message_hex),
            hex::decode(&self.signature_hex),
        ) else {
            return false;
        };
        verify_schnorr(&key, &sha256(&message), &signature)
    }
}

/// Oldest price a signer acts on, and how far ahead of its clock one may be.
pub const MAX_SIGNED_PRICE_AGE_SECONDS: i64 = 600;

/// Reads a price after checking that the oracle signed it and that it is
/// recent. A server can then neither invent a price nor bring back an old one.
pub fn check_signed_price(
    signed: &SignedPrice,
    oracle_public_key: &str,
    now_seconds: i64,
) -> Result<PriceMessage> {
    check_signed_price_age(
        signed,
        oracle_public_key,
        now_seconds,
        MAX_SIGNED_PRICE_AGE_SECONDS,
    )
}

/// [`check_signed_price`] with another limit on the age.
pub fn check_signed_price_age(
    signed: &SignedPrice,
    oracle_public_key: &str,
    now_seconds: i64,
    max_age_seconds: i64,
) -> Result<PriceMessage> {
    if !signed.is_signed_by(oracle_public_key) {
        bail!("The price is not signed by the oracle of this series; nothing was signed.");
    }
    let price = parse_price_message(&signed.message_hex)?;
    let age = now_seconds - price.timestamp;
    if age > max_age_seconds {
        bail!("The price was signed {age} seconds ago; nothing was signed. Check this device's clock.");
    }
    if -age > MAX_SIGNED_PRICE_AGE_SECONDS {
        bail!(
            "The price was signed {} seconds from now; nothing was signed. Check this device's clock.",
            -age
        );
    }
    Ok(price)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::crypto::Key;

    /// A price signed with a test key.
    pub(crate) fn signed_price(
        key: &Key,
        timestamp: i64,
        sequence: i32,
        price: i32,
    ) -> SignedPrice {
        let mut message = Vec::new();
        message.extend_from_slice(&(timestamp as u32).to_le_bytes());
        message.extend_from_slice(&(sequence as u32).to_le_bytes());
        message.extend_from_slice(&sequence.to_le_bytes());
        message.extend_from_slice(&price.to_le_bytes());
        SignedPrice {
            signature_hex: hex::encode(key.sign_schnorr(&sha256(&message))),
            message_hex: hex::encode(message),
        }
    }

    #[test]
    fn dates_are_written_like_the_web_page_writes_them() {
        assert_eq!(iso_time(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_time(951_782_399), "2000-02-28T23:59:59.000Z");
        assert_eq!(iso_time(951_782_400), "2000-02-29T00:00:00.000Z");
        assert_eq!(iso_time(1_839_412_800), "2028-04-15T12:00:00.000Z");
        assert_eq!(iso_time(4_102_444_799), "2099-12-31T23:59:59.000Z");
    }

    #[test]
    fn own_oracles_come_first_and_cannot_repeat() {
        let key = Key::from_secret(&[9; 32]).unwrap().public_key_hex();
        let catalog = catalog_with(&[key.to_uppercase()], 1_900_000_000).unwrap();
        assert_eq!(catalog.len(), 10);
        assert_eq!(catalog[0].public_key, key);
        assert_eq!(catalog[0].unit_code, "USD");
        assert_eq!(catalog[0].ending_timestamp, 1_900_000_000);
        assert!(catalog_with(&[key.clone(), key], 1).is_err());
        assert!(catalog_with(&[catalog[1].public_key.clone()], 1).is_err());
        assert!(catalog_with(&["02".into()], 1).is_err());
    }

    #[test]
    fn a_contract_has_to_mature_before_the_oracle_stops() {
        let usd = &public_oracles()[0];
        let latest = usd.latest_safe_maturity();
        assert!(usd.check_maturity(latest).is_ok());
        assert!(usd.check_maturity(latest + 1).is_err());
        assert!(usd.is_open_for_new_contracts(latest - 7_200));
        assert!(!usd.is_open_for_new_contracts(latest - 7_199));
    }

    #[test]
    fn prices_count_only_when_signed_and_recent() {
        let key = Key::from_secret(&[9; 32]).unwrap();
        let now = 1_800_000_000;
        let signed = signed_price(&key, now, 7, 40_000);
        let oracle = key.public_key_hex();
        let price = check_signed_price(&signed, &oracle, now + 600).unwrap();
        assert_eq!((price.price, price.price_sequence), (40_000, 7));
        assert!(check_signed_price(&signed, &oracle, now + 601).is_err());
        assert!(check_signed_price(&signed, &oracle, now - 600).is_ok());
        assert!(check_signed_price(&signed, &oracle, now - 601).is_err());
        let other = Key::from_secret(&[8; 32]).unwrap().public_key_hex();
        assert!(check_signed_price(&signed, &other, now).is_err());
        for (sequence, price) in [(0, 40_000), (-1, 40_000), (7, 0), (7, -1)] {
            let signed = signed_price(&key, now, sequence, price);
            assert!(check_signed_price(&signed, &oracle, now).is_err());
        }
    }
}
