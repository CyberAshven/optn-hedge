// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026-2027 OPTN Labs. Additional terms: see NOTICE.

//! Numbers as the JSON API and the stored records write them.

use serde::Serializer;

/// Rounds half up, like the web page does.
pub fn round(value: f64) -> f64 {
    let floor = value.floor();
    if value - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    }
}

/// Rounds to `digits` decimals; a value exactly halfway goes up.
pub fn to_fixed(value: f64, digits: usize) -> f64 {
    let scale = 10f64.powi(digits as i32);
    let scaled = value * scale;
    // Exact for every value that really sits halfway: those are short binary fractions.
    if scaled.fract() == 0.5 && (value * 2f64.powi(digits as i32 + 1)).fract() == 0.0 {
        return (scaled.floor() + 1.0) / scale;
    }
    format!("{value:.digits$}").parse().unwrap_or(value)
}

/// Writes whole numbers without a decimal point (`10`, not `10.0`).
pub fn serialize<S: Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        serializer.serialize_i64(*value as i64)
    } else {
        serializer.serialize_f64(*value)
    }
}

/// The same for optional numbers; `None` is `null`.
pub mod option {
    use serde::Serializer;

    pub fn serialize<S: Serializer>(value: &Option<f64>, serializer: S) -> Result<S::Ok, S::Error> {
        match value {
            Some(number) => super::serialize(number, serializer),
            None => serializer.serialize_none(),
        }
    }
}

/// Satoshi amounts, prices and timestamps kept as decimal strings (`"1332"`).
pub mod text {
    use serde::{de::Error, Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(value: &i64, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(value)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse()
            .map_err(|_| D::Error::custom(format!("not a whole number: {text:?}")))
    }
}

/// [`text`] for optional fields.
pub mod option_text {
    use serde::{de::Error, Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(value: &Option<i64>, serializer: S) -> Result<S::Ok, S::Error> {
        match value {
            Some(number) => serializer.collect_str(number),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<i64>, D::Error> {
        Option::<String>::deserialize(deserializer)?
            .map(|text| {
                text.parse()
                    .map_err(|_| D::Error::custom(format!("not a whole number: {text:?}")))
            })
            .transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounds_half_up() {
        assert_eq!(round(2.5), 3.0);
        assert_eq!(round(2.499_999), 2.0);
        assert_eq!(round(0.499_999_999_999_999_94), 0.0);
        assert_eq!(round(-2.5), -2.0);
        assert_eq!(round(-2.6), -3.0);
    }

    #[test]
    fn fixed_decimals_round_exact_halves_up() {
        assert_eq!(to_fixed(1.125, 2), 1.13);
        assert_eq!(to_fixed(1.375, 2), 1.38);
        assert_eq!(to_fixed(2.0, 2), 2.0);
        assert_eq!(to_fixed(1.005, 2), 1.0); // really 1.00499999999999989...
        assert_eq!(to_fixed(3.999_6, 2), 4.0);
        assert_eq!(to_fixed(0.007_812_5, 6), 0.007_813);
    }
}
