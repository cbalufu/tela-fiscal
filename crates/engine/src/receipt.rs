//! What an app hands to the engine, and what it gets back.

use core::fmt;
use core::str::FromStr;

use serde::Serialize;
use sha2::{Digest, Sha256};
use tela_fiscal_core::{
    Adjustment, Buyer, Cents, Currency, FiscalDayNo, FiscalHash, InvalidValue, InvoiceNo,
    LinePrices, LocalDateTime, Original, Payment, ReceiptCounter, ReceiptDraft, ReceiptGlobalNo,
    ReceiptKind, ReceiptLine, ReceiptTaxes, VerificationCode,
};

use crate::storage::StorageError;
use crate::wire;

/// The app's own name for one attempt to issue a receipt. Sending it again
/// returns the first result instead of a second receipt.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IdempotencyKey(String);

impl IdempotencyKey {
    /// The key as it was given.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for IdempotencyKey {
    type Err = InvalidValue;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        // Anything outside this could be changed on its way through a header.
        if (1..=255).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_graphic()) {
            Ok(Self(s.to_owned()))
        } else {
            Err(InvalidValue {
                what: "idempotency key",
                expected: "1 to 255 ASCII letters, digits or symbols, with no spaces",
            })
        }
    }
}

/// How a note changes an earlier receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// The invoice being changed. It must have been issued by this device.
    pub original: ReceiptGlobalNo,
    /// Why.
    pub notes: String,
}

/// The kind of receipt to issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewReceiptKind {
    /// An ordinary sale.
    FiscalInvoice,
    /// Gives money back on an earlier invoice.
    CreditNote(Change),
    /// Charges more on an earlier invoice.
    DebitNote(Change),
}

/// A receipt to issue. The engine works out the date, tax, total and number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewReceipt {
    /// Invoice, credit note or debit note.
    pub kind: NewReceiptKind,
    /// The invoice number from the accounting system. It must never repeat for
    /// the taxpayer. The engine only sees the numbers used on this device.
    pub invoice_no: InvoiceNo,
    /// The currency of every amount.
    pub currency: Currency,
    /// Whether the lines include tax.
    pub prices: LinePrices,
    /// What was sold. Negative on a credit note.
    pub lines: Vec<ReceiptLine>,
    /// How it was paid. Negative on a credit note.
    pub payments: Vec<Payment>,
    /// Who bought, if known.
    pub buyer: Option<Buyer>,
}

/// Everything the app chose, in a fixed form. Its hash is saved, so a change
/// here makes a retry from before an upgrade look like different content. New
/// fields must be left out when they are empty.
#[derive(Serialize)]
struct Content<'a> {
    kind: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    original: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    notes: Option<&'a str>,
    invoice_no: &'a str,
    currency: &'a str,
    tax_inclusive: bool,
    lines: Vec<ContentLine<'a>>,
    payments: Vec<(&'a str, i64)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    buyer: Option<(&'a str, &'a str)>,
}

#[derive(Serialize)]
struct ContentLine<'a> {
    kind: &'a str,
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    hs_code: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    price: Option<String>,
    quantity: String,
    total: i64,
    tax_id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    tax_code: Option<&'a str>,
}

impl NewReceipt {
    pub(crate) const fn change(&self) -> Option<&Change> {
        match &self.kind {
            NewReceiptKind::FiscalInvoice => None,
            NewReceiptKind::CreditNote(change) | NewReceiptKind::DebitNote(change) => Some(change),
        }
    }

    /// The SHA-256 of the content, in hex. Tells a retry from a reused key.
    pub(crate) fn fingerprint(&self) -> Result<String, StorageError> {
        let change = self.change();
        let content = Content {
            kind: match self.kind {
                NewReceiptKind::FiscalInvoice => "invoice",
                NewReceiptKind::CreditNote(_) => "credit",
                NewReceiptKind::DebitNote(_) => "debit",
            },
            original: change.map(|change| change.original.get()),
            notes: change.map(|change| change.notes.as_str()),
            invoice_no: self.invoice_no.as_str(),
            currency: self.currency.as_str(),
            tax_inclusive: self.prices == LinePrices::TaxInclusive,
            lines: self
                .lines
                .iter()
                .map(|line| ContentLine {
                    kind: wire::line_kind(line.kind),
                    name: line.name.as_str(),
                    hs_code: line.hs_code.as_ref().map(|code| code.as_str()),
                    price: line.price.map(|price| price.to_string()),
                    quantity: line.quantity.to_string(),
                    total: line.total.get(),
                    tax_id: line.tax_id.get(),
                    tax_code: line.tax_code.as_ref().map(|code| code.as_str()),
                })
                .collect(),
            payments: self
                .payments
                .iter()
                .map(|payment| (payment.money_type.fdms_name(), payment.amount.get()))
                .collect(),
            buyer: self
                .buyer
                .as_ref()
                .map(|buyer| (buyer.name.as_str(), buyer.tin.as_str())),
        };
        let json = serde_json::to_vec(&content).map_err(StorageError::new)?;
        Ok(hex(&Sha256::digest(json)))
    }

    /// The draft to check, once the original of a note has been looked up.
    pub(crate) fn draft(&self, original: Option<Original>) -> Option<ReceiptDraft> {
        let adjustment = |change: &Change| {
            Some(Adjustment {
                original: original.clone()?,
                notes: change.notes.clone(),
            })
        };
        Some(ReceiptDraft {
            kind: match &self.kind {
                NewReceiptKind::FiscalInvoice => ReceiptKind::FiscalInvoice,
                NewReceiptKind::CreditNote(change) => ReceiptKind::CreditNote(adjustment(change)?),
                NewReceiptKind::DebitNote(change) => ReceiptKind::DebitNote(adjustment(change)?),
            },
            invoice_no: self.invoice_no.clone(),
            currency: self.currency,
            prices: self.prices,
            lines: self.lines.clone(),
            payments: self.payments.clone(),
            buyer: self.buyer.clone(),
        })
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// How far a receipt has got with FDMS (section 8.2 of DESIGN.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptState {
    /// Saved, and waiting to be sent.
    Queued,
    /// Sent, with no answer yet.
    Sending,
    /// FDMS has it, and found nothing wrong.
    Accepted,
    /// FDMS has it, and found something wrong.
    AcceptedWithErrors,
    /// FDMS refused it, and sending it again won't help.
    NeedsAttention,
}

impl ReceiptState {
    const ALL: [Self; 5] = [
        Self::Queued,
        Self::Sending,
        Self::Accepted,
        Self::AcceptedWithErrors,
        Self::NeedsAttention,
    ];

    /// The name used in the database and the API.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Sending => "sending",
            Self::Accepted => "accepted",
            Self::AcceptedWithErrors => "accepted_with_errors",
            Self::NeedsAttention => "needs_attention",
        }
    }

    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.as_str() == name)
    }
}

impl fmt::Display for ReceiptState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A receipt that is safely saved. It can be printed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedReceipt {
    /// How far it has got with FDMS.
    pub state: ReceiptState,
    /// Its fiscal day.
    pub day_no: FiscalDayNo,
    /// Its place in the day.
    pub counter: ReceiptCounter,
    /// Its place in the life of the device.
    pub global_no: ReceiptGlobalNo,
    /// The date it was signed with. Print this one.
    pub date: LocalDateTime,
    /// The currency of every amount.
    pub currency: Currency,
    /// The total.
    pub total: Cents,
    /// The tax summary.
    pub taxes: ReceiptTaxes,
    /// The hash that was signed.
    pub hash: FiscalHash,
    /// The text for the QR code.
    pub qr_url: String,
    /// The code to print under it.
    pub verification_code: VerificationCode,
    /// What FDMS said about it, once it has the receipt.
    pub fdms: Option<Acknowledgement>,
}

/// FDMS's answer to a receipt it has stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Acknowledgement {
    /// FDMS's own ID for the receipt.
    pub receipt_id: i64,
    /// What it found wrong. The receipt is stored all the same.
    pub problems: Vec<FdmsProblem>,
}

impl Acknowledgement {
    /// Whether FDMS won't close the day by itself because of this receipt.
    pub fn stops_the_close(&self) -> bool {
        let yellow = |problem: &FdmsProblem| problem.color.eq_ignore_ascii_case("yellow");
        !self.problems.iter().all(yellow)
    }
}

/// One rule that FDMS says a receipt breaks (§8.2.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FdmsProblem {
    /// Such as `RCPT020`.
    pub rule: String,
    /// `Red`, `Grey` or `Yellow`, as FDMS wrote it. All but yellow keep the day
    /// from closing.
    pub color: String,
}

/// A fiscal day that is safely saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenedDay {
    /// Its number.
    pub day_no: FiscalDayNo,
    /// When it was opened.
    pub opened_at: LocalDateTime,
}
