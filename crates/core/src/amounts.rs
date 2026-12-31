//! Prices, quantities, and every place where an amount is rounded.
//!
//! **Provisional.** The spec gives the formulas but not how to round, or how
//! big a difference FDMS accepts. See open question 9 in DESIGN.md. All rounding
//! goes through [`divide`], so a different answer changes one function.

use core::fmt;
use core::str::FromStr;

use crate::types::{Cents, InvalidValue, TaxPercent, decimal, invalid};

/// FDMS holds prices and quantities as Decimal(25,6).
const PLACES: u32 = 6;

/// A price in millionths times a quantity in millionths. This many of the result
/// make one cent.
const PRODUCT_PER_CENT: i128 = 10_000_000_000;

/// The price of one item, to six decimal places. Negative on a discount, and
/// on a credit note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Price(i64);

impl Price {
    /// Whether the price is above zero (1), zero (0) or below it (-1).
    pub(crate) const fn sign(self) -> i64 {
        self.0.signum()
    }

    /// The line total for this price and quantity, rounded to the cent.
    /// `None` if it is too large.
    pub fn times(self, quantity: Quantity) -> Option<Cents> {
        let product = i128::from(self.0).checked_mul(i128::from(quantity.0))?;
        divide(product, PRODUCT_PER_CENT)
    }
}

/// Writes a number of millionths in full, such as `1.250000`.
fn write_millionths(f: &mut fmt::Formatter<'_>, magnitude: u64) -> fmt::Result {
    write!(f, "{}.{:06}", magnitude / 1_000_000, magnitude % 1_000_000)
}

/// Writes all six places, such as `-1.250000`.
impl fmt::Display for Price {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0 < 0 {
            f.write_str("-")?;
        }
        write_millionths(f, self.0.unsigned_abs())
    }
}

/// Parses `"25"`, `"1081.08"` or `"-0.333333"`. More than six decimal places is
/// an error, never rounded.
impl FromStr for Price {
    type Err = InvalidValue;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (negative, magnitude) = match s.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, s),
        };
        decimal(magnitude, PLACES)
            .and_then(|v| i64::try_from(v).ok())
            .and_then(|v| if negative { v.checked_neg() } else { Some(v) })
            .map(Self)
            .ok_or(invalid(
                "price",
                "a decimal with at most six places, such as 1.25",
            ))
    }
}

/// How much was sold, to six decimal places. Always above zero, on credit notes
/// too (FDMS rule RCPT023).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Quantity(u64);

/// Writes all six places, such as `0.555000`.
impl fmt::Display for Quantity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_millionths(f, self.0)
    }
}

/// Parses `"3"` or `"0.555"`.
impl FromStr for Quantity {
    type Err = InvalidValue;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        decimal(s, PLACES)
            .filter(|millionths| *millionths > 0)
            .map(Self)
            .ok_or(invalid(
                "quantity",
                "a decimal above zero with at most six places, such as 0.555",
            ))
    }
}

/// The tax contained in an amount that includes it. `None` if out of range.
pub(crate) fn tax_within(amount: Cents, percent: TaxPercent) -> Option<Cents> {
    let rate = i128::from(percent.hundredths());
    divide(
        i128::from(amount.get()).checked_mul(rate)?,
        rate.checked_add(10_000)?,
    )
}

/// The tax to add to an amount that excludes it, rounded like a receipt's.
/// `None` if out of range.
pub fn tax_on(amount: Cents, percent: TaxPercent) -> Option<Cents> {
    let rate = i128::from(percent.hundredths());
    divide(i128::from(amount.get()).checked_mul(rate)?, 10_000)
}

/// Divides and rounds to the nearest cent, with halves away from zero.
///
/// `by` must be above zero.
fn divide(amount: i128, by: i128) -> Option<Cents> {
    let doubled = amount.checked_abs()?.checked_mul(2)?.checked_add(by)?;
    let magnitude = doubled.checked_div(by.checked_mul(2)?)?;
    let signed = magnitude.checked_mul(amount.signum())?;
    i64::try_from(signed).ok().map(Cents::new)
}

#[cfg(kani)]
#[path = "proofs/rounding.rs"]
mod proofs;
