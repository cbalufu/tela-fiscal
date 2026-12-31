//! Values that appear in signed data.
//!
//! Each has its own type so they cannot be swapped, and each is checked once,
//! when it is built. Anything that would sign ambiguously is refused here.

use core::fmt;
use core::str::FromStr;

use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::{DateTime, Datelike, Months, NaiveDate, NaiveDateTime, TimeDelta};
use sha2::{Digest, Sha256};

/// A value that cannot be used in signed data, and what was expected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid {what}: expected {expected}")]
pub struct InvalidValue {
    /// The name of the rejected value.
    pub what: &'static str,
    /// The form it should have had.
    pub expected: &'static str,
}

pub(crate) const fn invalid(what: &'static str, expected: &'static str) -> InvalidValue {
    InvalidValue { what, expected }
}

/// Parses digits only: `u64::from_str` would also accept a leading `+`.
fn digits(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// Parses a plain decimal into units of its last allowed place, so `1.5` with
/// two places is 150.
pub(crate) fn decimal(s: &str, places: u32) -> Option<u64> {
    let (whole, fraction) = s.split_once('.').unwrap_or((s, "0"));
    let missing = places.checked_sub(u32::try_from(fraction.len()).ok()?)?;
    let fraction = digits(fraction)?.checked_mul(10_u64.checked_pow(missing)?)?;
    digits(whole)?
        .checked_mul(10_u64.checked_pow(places)?)?
        .checked_add(fraction)
}

/// Money in the smallest unit of its currency. Negative on credit notes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Cents(i64);

impl Cents {
    /// No money.
    pub const ZERO: Self = Self(0);

    /// Wraps an amount already in cents.
    pub const fn new(cents: i64) -> Self {
        Self(cents)
    }

    /// The amount in cents.
    pub const fn get(self) -> i64 {
        self.0
    }

    /// Adds, or returns `None` on overflow.
    pub const fn checked_add(self, other: Self) -> Option<Self> {
        match self.0.checked_add(other.0) {
            Some(sum) => Some(Self(sum)),
            None => None,
        }
    }

    /// Adds up amounts, or returns `None` on overflow.
    pub fn checked_sum(amounts: impl IntoIterator<Item = Self>) -> Option<Self> {
        amounts.into_iter().try_fold(Self::ZERO, Self::checked_add)
    }
}

/// Parses `"10"`, `"10.5"`, `"10.00"` or `"-10.00"`. More than two decimal
/// places is an error, never rounded.
impl FromStr for Cents {
    type Err = InvalidValue;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (negative, magnitude) = match s.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, s),
        };
        decimal(magnitude, 2)
            .map(i128::from)
            .and_then(|v| if negative { v.checked_neg() } else { Some(v) })
            .and_then(|v| i64::try_from(v).ok())
            .map(Self)
            .ok_or(invalid(
                "amount",
                "a decimal with at most two places, such as 10.00",
            ))
    }
}

/// Writes the amount as a decimal, such as `-10.05`. Signed data uses
/// [`Cents::get`] instead.
impl fmt::Display for Cents {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sign = if self.0 < 0 { "-" } else { "" };
        let magnitude = self.0.unsigned_abs();
        write!(f, "{sign}{}.{:02}", magnitude / 100, magnitude % 100)
    }
}

/// A tax rate in hundredths of a percent, as FDMS defines it: Decimal(5,2).
///
/// An exempt tax has no rate, which is `None` and not zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TaxPercent(u32);

impl TaxPercent {
    /// The largest rate a Decimal(5,2) can hold: 999.99%.
    pub const MAX_HUNDREDTHS: u32 = 99_999;

    /// No tax. Not the same as exempt, which has no rate.
    pub const ZERO: Self = Self(0);

    /// Builds a rate from hundredths of a percent: 1450 is 14.5%.
    pub const fn from_hundredths(hundredths: u32) -> Result<Self, InvalidValue> {
        if hundredths > Self::MAX_HUNDREDTHS {
            return Err(invalid("tax percent", "0.00 to 999.99"));
        }
        Ok(Self(hundredths))
    }

    /// The rate in hundredths of a percent.
    pub const fn hundredths(self) -> u32 {
        self.0
    }
}

impl FromStr for TaxPercent {
    type Err = InvalidValue;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let error = invalid("tax percent", "0.00 to 999.99, at most two decimal places");
        let value = decimal(s, 2).and_then(|v| u32::try_from(v).ok());
        value
            .and_then(|v| Self::from_hundredths(v).ok())
            .ok_or(error)
    }
}

/// Always two decimals, as signed data requires: `15.00`, `14.50`, `0.00`.
impl fmt::Display for TaxPercent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{:02}", self.0 / 100, self.0 % 100)
    }
}

/// FDMS declares these as a signed 32-bit `Int`.
const FDMS_INT_MAX: u32 = i32::MAX.unsigned_abs();

macro_rules! number {
    ($(#[$doc:meta])* $name:ident, $what:literal, $min:literal, $expected:literal) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(u32);

        impl $name {
            /// Checks the number against the range FDMS can hold.
            pub const fn new(value: u32) -> Result<Self, InvalidValue> {
                match value {
                    $min..=FDMS_INT_MAX => Ok(Self(value)),
                    _ => Err(invalid($what, $expected)),
                }
            }

            /// The plain number.
            pub const fn get(self) -> u32 {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }
    };
}

macro_rules! sequence {
    ($name:ident) => {
        impl $name {
            /// The first number in the sequence.
            pub const FIRST: Self = Self(1);

            /// The number that must follow, or `None` once FDMS cannot hold it.
            pub const fn next(self) -> Option<Self> {
                match self.0.checked_add(1) {
                    Some(value) if value <= FDMS_INT_MAX => Some(Self(value)),
                    _ => None,
                }
            }
        }
    };
}

number!(
    /// The number ZIMRA gave the fiscal device.
    DeviceId,
    "device ID",
    1,
    "1 to 2147483647"
);
number!(
    /// Which tax applies, as listed in the FDMS config.
    TaxId,
    "tax ID",
    0,
    "0 to 2147483647"
);
number!(
    /// The number of a fiscal day.
    FiscalDayNo,
    "fiscal day number",
    1,
    "1 to 2147483647"
);
number!(
    /// A receipt's place in its fiscal day. Restarts at 1 each day.
    ReceiptCounter,
    "receipt counter",
    1,
    "1 to 2147483647"
);
number!(
    /// A receipt's place in the life of the device.
    ReceiptGlobalNo,
    "receipt global number",
    1,
    "1 to 2147483647"
);
sequence!(FiscalDayNo);
sequence!(ReceiptCounter);
sequence!(ReceiptGlobalNo);

/// An ISO 4217 currency code, uppercase.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub struct Currency([u8; 3]);

impl Currency {
    /// The code, such as `USD`.
    pub fn as_str(&self) -> &str {
        // Only uppercase ASCII gets past `from_str`, so this never falls back.
        core::str::from_utf8(&self.0).unwrap_or_default()
    }
}

impl FromStr for Currency {
    type Err = InvalidValue;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match <[u8; 3]>::try_from(s.as_bytes()) {
            Ok(code) if code.iter().all(u8::is_ascii_uppercase) => Ok(Self(code)),
            _ => Err(invalid("currency", "three uppercase letters, such as USD")),
        }
    }
}

impl fmt::Display for Currency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Debug for Currency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Currency({self})")
    }
}

/// The letter or code printed beside a tax, one to three characters.
///
/// Limited to `A-Z` and `0-9`. FDMS sorts tax lines by this code, and the spec
/// does not say how it orders lowercase or accented letters, so a wrong guess
/// would give a different hash.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TaxCode(String);

impl TaxCode {
    /// The code as it is signed.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for TaxCode {
    type Err = InvalidValue;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let allowed = |b: u8| b.is_ascii_uppercase() || b.is_ascii_digit();
        if (1..=3).contains(&s.len()) && s.bytes().all(allowed) {
            Ok(Self(s.to_owned()))
        } else {
            Err(invalid("tax code", "one to three characters from A-Z, 0-9"))
        }
    }
}

macro_rules! text {
    ($(#[$doc:meta])* $name:ident, $what:literal, $max:literal, $expected:literal) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(String);

        impl $name {
            /// The text as it was given.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl FromStr for $name {
            type Err = InvalidValue;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                // Counted in UTF-16 units, which is never fewer than characters.
                if s.trim().is_empty() || s.encode_utf16().count() > $max {
                    return Err(invalid($what, $expected));
                }
                Ok(Self(s.to_owned()))
            }
        }
    };
}

text!(
    /// The invoice number from the accounting system. It must never repeat for
    /// the taxpayer (RCPT013), which only the caller can make sure of.
    InvoiceNo,
    "invoice number",
    50,
    "1 to 50 characters"
);
text!(
    /// What was sold on one line.
    LineName,
    "line name",
    200,
    "1 to 200 characters"
);
text!(
    /// The buyer's registered name.
    ///
    /// §4.7 allows 250 characters, but ZIMRA's Swagger file allows 200, and a
    /// longer name would be refused after the receipt took its number.
    BuyerName,
    "buyer name",
    200,
    "1 to 200 characters"
);
text!(
    /// The fiscal serial number that ZIMRA has for the device (§4.1). It isn't
    /// always the one printed on the machine.
    SerialNo,
    "device serial number",
    20,
    "1 to 20 characters"
);

macro_rules! digit_text {
    ($(#[$doc:meta])* $name:ident, $what:literal, $lengths:pat, $expected:literal) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(String);

        impl $name {
            /// The digits as they were given.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl FromStr for $name {
            type Err = InvalidValue;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                if matches!(s.len(), $lengths) && s.bytes().all(|b| b.is_ascii_digit()) {
                    Ok(Self(s.to_owned()))
                } else {
                    Err(invalid($what, $expected))
                }
            }
        }
    };
}

digit_text!(
    /// A product or service code from the national Harmonized System list.
    HsCode,
    "HS code",
    4 | 8,
    "4 or 8 digits"
);
digit_text!(
    /// A buyer's taxpayer number.
    ///
    /// The spec says only that it has up to ten characters. The maintainer's
    /// earlier client requires ten digits.
    BuyerTin,
    "buyer TIN",
    10,
    "10 digits"
);

/// The kind of receipt (§5.4.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReceiptType {
    /// An ordinary sale.
    FiscalInvoice,
    /// Reduces an earlier receipt. Its amounts are negative.
    CreditNote,
    /// Adds to an earlier receipt.
    DebitNote,
}

impl ReceiptType {
    /// The uppercase name used in signed data.
    pub const fn signing_name(self) -> &'static str {
        match self {
            Self::FiscalInvoice => "FISCALINVOICE",
            Self::CreditNote => "CREDITNOTE",
            Self::DebitNote => "DEBITNOTE",
        }
    }

    /// The name used in requests to FDMS.
    pub const fn fdms_name(self) -> &'static str {
        match self {
            Self::FiscalInvoice => "FiscalInvoice",
            Self::CreditNote => "CreditNote",
            Self::DebitNote => "DebitNote",
        }
    }
}

/// Parses the name used in requests to FDMS.
impl FromStr for ReceiptType {
    type Err = InvalidValue;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        [Self::FiscalInvoice, Self::CreditNote, Self::DebitNote]
            .into_iter()
            .find(|kind| kind.fdms_name() == s)
            .ok_or(invalid("receipt type", "a name from §5.4.6"))
    }
}

/// How a receipt was paid. Declared in the order of §5.4.5, which is the order
/// signed data sorts by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MoneyType {
    /// Notes and coins.
    Cash,
    /// A bank card.
    Card,
    /// A mobile wallet.
    MobileWallet,
    /// A coupon or voucher.
    Coupon,
    /// Sold on credit.
    Credit,
    /// A bank transfer.
    BankTransfer,
    /// Anything else.
    Other,
}

impl MoneyType {
    /// The uppercase name used in signed data.
    pub const fn signing_name(self) -> &'static str {
        match self {
            Self::Cash => "CASH",
            Self::Card => "CARD",
            Self::MobileWallet => "MOBILEWALLET",
            Self::Coupon => "COUPON",
            Self::Credit => "CREDIT",
            Self::BankTransfer => "BANKTRANSFER",
            Self::Other => "OTHER",
        }
    }

    /// The name used in requests to FDMS.
    pub const fn fdms_name(self) -> &'static str {
        match self {
            Self::Cash => "Cash",
            Self::Card => "Card",
            Self::MobileWallet => "MobileWallet",
            Self::Coupon => "Coupon",
            Self::Credit => "Credit",
            Self::BankTransfer => "BankTransfer",
            Self::Other => "Other",
        }
    }
}

/// Parses the name used in requests to FDMS.
impl FromStr for MoneyType {
    type Err = InvalidValue;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        [
            Self::Cash,
            Self::Card,
            Self::MobileWallet,
            Self::Coupon,
            Self::Credit,
            Self::BankTransfer,
            Self::Other,
        ]
        .into_iter()
        .find(|kind| kind.fdms_name() == s)
        .ok_or(invalid("money type", "a name from §5.4.5"))
    }
}

/// Dates must fit the four-digit year that signed data uses.
fn four_digit_year(date: NaiveDate) -> bool {
    (1..=9999).contains(&date.year())
}

/// A calendar date in local time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LocalDate(NaiveDate);

impl LocalDate {
    /// Writes `ddMMyyyy`, the form used in the QR code.
    pub(crate) fn qr_format(self) -> impl fmt::Display {
        self.0.format("%d%m%Y")
    }
}

/// Parses exactly `YYYY-MM-DD`.
impl FromStr for LocalDate {
    type Err = InvalidValue;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        NaiveDate::parse_from_str(s, "%Y-%m-%d")
            .ok()
            .filter(|date| four_digit_year(*date))
            .map(Self)
            // Chrono accepts unpadded fields; signed data does not.
            .filter(|date| date.to_string() == s)
            .ok_or(invalid("date", "a real date as YYYY-MM-DD"))
    }
}

impl fmt::Display for LocalDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.format("%Y-%m-%d").fmt(f)
    }
}

/// A date and time in local time, to the second, with no time zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LocalDateTime(NaiveDateTime);

/// Zimbabwe is two hours ahead of UTC all year.
const ZIMBABWE_OFFSET_SECONDS: i64 = 2 * 60 * 60;

impl LocalDateTime {
    /// The time in Zimbabwe at a Unix time in seconds, whatever time zone the
    /// machine is set to. `None` outside the years 1 to 9999.
    pub fn in_zimbabwe(unix_seconds: i64) -> Option<Self> {
        let local = unix_seconds.checked_add(ZIMBABWE_OFFSET_SECONDS)?;
        DateTime::from_timestamp(local, 0)
            .map(|at| at.naive_utc())
            .filter(|at| four_digit_year(at.date()))
            .map(Self)
    }

    /// The calendar date.
    pub const fn date(self) -> LocalDate {
        LocalDate(self.0.date())
    }

    /// One second later, or `None` past the year 9999.
    pub(crate) fn next_second(self) -> Option<Self> {
        self.0
            .checked_add_signed(TimeDelta::seconds(1))
            .filter(|at| four_digit_year(at.date()))
            .map(Self)
    }

    /// The same time this many months earlier, or `None` before the year 1. A
    /// day the earlier month does not have becomes that month's last.
    pub(crate) fn months_earlier(self, months: u32) -> Option<Self> {
        self.0
            .checked_sub_months(Months::new(months))
            .filter(|at| four_digit_year(at.date()))
            .map(Self)
    }

    /// Whole seconds from `earlier` to this time.
    pub fn seconds_since(self, earlier: Self) -> i64 {
        self.0.signed_duration_since(earlier.0).num_seconds()
    }
}

/// Parses exactly `YYYY-MM-DDTHH:mm:ss`. Fractions, time zones and leap
/// seconds are refused rather than dropped.
impl FromStr for LocalDateTime {
    type Err = InvalidValue;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S")
            .ok()
            .filter(|at| four_digit_year(at.date()) && !s.ends_with(":60"))
            .map(Self)
            .filter(|at| at.to_string() == s)
            .ok_or(invalid(
                "date and time",
                "a real local time as YYYY-MM-DDTHH:mm:ss",
            ))
    }
}

impl fmt::Display for LocalDateTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.format("%Y-%m-%dT%H:%M:%S").fmt(f)
    }
}

/// The SHA-256 of a receipt or fiscal day signing string. Written as base64.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct FiscalHash([u8; 32]);

impl FiscalHash {
    /// Hashes a signing string, once.
    pub(crate) fn of(signing_string: &str) -> Self {
        Self(Sha256::digest(signing_string.as_bytes()).into())
    }

    /// The digest to hand to a signer that does not hash again.
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl FromStr for FiscalHash {
    type Err = InvalidValue;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        STANDARD
            .decode(s)
            .ok()
            .and_then(|bytes| bytes.try_into().ok())
            .map(Self)
            .ok_or(invalid("hash", "32 bytes as base64"))
    }
}

impl fmt::Display for FiscalHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&STANDARD.encode(self.0))
    }
}

impl fmt::Debug for FiscalHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FiscalHash({self})")
    }
}
