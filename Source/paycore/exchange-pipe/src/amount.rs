use serde::{de, Deserialize, Deserializer, Serialize, Serializer};
use std::{fmt, str::FromStr};

const DIGITS: usize = 12;
const SCALE: u128 = 1_000_000_000_000;
const MAX_UNITS: u128 = 999_999_999_999_999_999;

/// Unsigned decimal with twelve fractional places and checked arithmetic.
/// Wire format is a plain decimal string. Scientific notation is rejected.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Amount(u128);

impl Amount {
    pub const ZERO: Self = Self(0);

    pub fn is_positive(self) -> bool {
        self.0 > 0
    }

    pub fn checked_add(self, other: Self) -> Option<Self> {
        Self::bounded(self.0.checked_add(other.0)?)
    }

    pub fn checked_sub(self, other: Self) -> Option<Self> {
        Some(Self(self.0.checked_sub(other.0)?))
    }

    pub fn checked_mul(self, other: Self) -> Option<Self> {
        let product = self.0.checked_mul(other.0)?;
        Self::bounded(product.checked_div(SCALE)?)
    }

    pub fn checked_mul_up(self, other: Self) -> Option<Self> {
        let product = self
            .0
            .checked_mul(other.0)?
            .checked_add(SCALE.saturating_sub(1))?;
        Self::bounded(product.checked_div(SCALE)?)
    }

    /// Round the percentage to millionths, then round the fee up to an atomic unit.
    pub fn checked_percent_fee(self, percentage: Self, unit: Self) -> Option<Self> {
        if !self.on_step(unit) || percentage.0 > SCALE.checked_mul(100)? {
            return None;
        }
        let ppm_step = SCALE.checked_div(10_000)?;
        let ppm = percentage
            .0
            .checked_add(ppm_step.checked_div(2)?)?
            .checked_div(ppm_step)?;
        let fee_units = self
            .count(unit)?
            .checked_mul(ppm)?
            .checked_add(999_999)?
            .checked_div(1_000_000)?;
        Self::steps(unit, fee_units)
    }

    /// Whether the value has no more than `places` digits after the point.
    pub fn within_places(self, places: u32) -> bool {
        u32::try_from(DIGITS)
            .ok()
            .and_then(|digits| digits.checked_sub(places))
            .and_then(|spare| 10u128.checked_pow(spare))
            .is_some_and(|unit| self.0.checked_rem(unit) == Some(0))
    }

    pub fn on_step(self, step: Self) -> bool {
        self.0.checked_rem(step.0) == Some(0)
    }

    pub(crate) fn count(self, step: Self) -> Option<u128> {
        self.0.checked_div(step.0)
    }

    pub(crate) fn steps(step: Self, count: u128) -> Option<Self> {
        Self::bounded(step.0.checked_mul(count)?)
    }

    pub(crate) fn net_after_trade_fee(self, zero_fee: bool) -> Option<Self> {
        if zero_fee {
            return Some(self);
        }
        // Subtract a 0.2% fee by rounding the net amount down.
        let net = self.0.checked_mul(998)?.checked_div(1_000)?;
        Some(Self(net))
    }

    fn bounded(units: u128) -> Option<Self> {
        (units.checked_div(SCALE)? <= MAX_UNITS).then_some(Self(units))
    }
}

impl FromStr for Amount {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let (whole, fraction) = value
            .split_once('.')
            .map_or((value, None), |(whole, tail)| (whole, Some(tail)));
        if !(1..=18).contains(&whole.len()) || !whole.bytes().all(|b| b.is_ascii_digit()) {
            return Err("invalid amount");
        }
        let whole = whole
            .parse::<u128>()
            .ok()
            .filter(|n| *n <= MAX_UNITS)
            .ok_or("invalid amount")?;
        let units = whole.checked_mul(SCALE).ok_or("invalid amount")?;
        let Some(tail) = fraction else {
            return Ok(Self(units));
        };
        if !(1..=DIGITS).contains(&tail.len()) || !tail.bytes().all(|b| b.is_ascii_digit()) {
            return Err("invalid amount");
        }
        let places =
            u32::try_from(DIGITS.saturating_sub(tail.len())).map_err(|_| "invalid amount")?;
        let frac = tail.parse::<u128>().map_err(|_| "invalid amount")?;
        let frac = frac
            .checked_mul(10u128.checked_pow(places).ok_or("invalid amount")?)
            .ok_or("invalid amount")?;
        Ok(Self(units.checked_add(frac).ok_or("invalid amount")?))
    }
}

impl fmt::Display for Amount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let whole = self.0.checked_div(SCALE).ok_or(fmt::Error)?;
        let fraction = self.0.checked_rem(SCALE).ok_or(fmt::Error)?;
        if fraction == 0 {
            return write!(f, "{whole}");
        }
        let fraction = format!("{fraction:012}");
        write!(f, "{whole}.{}", fraction.trim_end_matches('0'))
    }
}

impl Serialize for Amount {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Amount {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        raw.parse().map_err(de::Error::custom)
    }
}
