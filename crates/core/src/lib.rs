//! Signing rules for Zimbabwe's Fiscalisation Data Management System (FDMS).
//!
//! This crate is pure logic: no network, disk or clock. It turns receipts and
//! fiscal days into the exact strings FDMS hashes, checks receipts against its rules, derives the fiscal counters,
//! and produces the QR data. "§" refers to a section of ZIMRA's Fiscal Device
//! Gateway API specification, v7.2.
//!
//! Not affiliated with or endorsed by ZIMRA.

pub mod amounts;
pub mod check;
pub mod clock;
pub mod counters;
pub mod day;
pub mod qr;
pub mod receipt;
pub mod signature;
pub mod types;

pub use amounts::{Price, Quantity, tax_on};
pub use check::{
    Adjustment, ApplicableTax, Buyer, CheckedReceipt, FiscalConfig, LineKind, LinePrices, OpenDay,
    Original, Problem, Problems, ReceiptDraft, ReceiptKind, ReceiptLine,
};
pub use clock::{ClockBehind, MAX_SECONDS_AHEAD, receipt_date};
pub use counters::{CounterError, CounterKey, DayCounters, TaxCounter};
pub use day::FiscalDay;
pub use qr::{VerificationCode, receipt_qr_url};
pub use receipt::{
    ChainLink, FdmsReceiptAcknowledgement, Payment, ReceiptFields, ReceiptTax, ReceiptTaxes,
    TaxLinesError,
};
pub use signature::{
    DeviceSignature, EcdsaSignature, KeyAlgorithm, KeyProtection, RsaSignature, SignError, Signed,
    Signer, sign, sign_checked,
};
pub use types::{
    BuyerName, BuyerTin, Cents, Currency, DeviceId, FiscalDayNo, FiscalHash, HsCode, InvalidValue,
    InvoiceNo, LineName, LocalDate, LocalDateTime, MoneyType, ReceiptCounter, ReceiptGlobalNo,
    ReceiptType, SerialNo, TaxCode, TaxId, TaxPercent,
};
