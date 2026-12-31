//! What a receipt signs (§13.2).

use core::fmt::Write;

use crate::signature::DeviceSignature;
use crate::types::{
    Cents, Currency, DeviceId, FiscalHash, LocalDateTime, MoneyType, ReceiptGlobalNo, ReceiptType,
    TaxCode, TaxId, TaxPercent,
};

/// One line of a receipt's tax summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptTax {
    /// Which tax, from the FDMS config.
    pub tax_id: TaxId,
    /// The printed code, if the receipt uses codes.
    pub tax_code: Option<TaxCode>,
    /// The rate, or `None` when exempt. Exempt is not the same as 0%.
    pub tax_percent: Option<TaxPercent>,
    /// The tax itself.
    pub tax_amount: Cents,
    /// Sales under this tax, including the tax.
    pub sales_amount_with_tax: Cents,
}

/// A set of tax lines that has no single signing order.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TaxLinesError {
    /// FDMS rule RCPT017.
    #[error("a receipt needs at least one tax line")]
    Empty,
    /// Both lines sort to the same place, so the hash would depend on which
    /// was listed first.
    #[error("two tax lines share tax ID {tax_id} and the same tax code; combine them")]
    Duplicate {
        /// The repeated tax ID.
        tax_id: TaxId,
    },
}

/// A receipt's tax lines, held in signing order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptTaxes(Vec<ReceiptTax>);

impl ReceiptTaxes {
    /// Sorts the lines by tax ID, then tax code with an absent code first.
    pub fn new(mut lines: Vec<ReceiptTax>) -> Result<Self, TaxLinesError> {
        if lines.is_empty() {
            return Err(TaxLinesError::Empty);
        }
        // `None` sorts before `Some`, which is the order the spec asks for.
        lines.sort_by(|a, b| (a.tax_id, &a.tax_code).cmp(&(b.tax_id, &b.tax_code)));
        let repeated = lines.windows(2).find_map(|pair| match pair {
            [a, b] if (a.tax_id, &a.tax_code) == (b.tax_id, &b.tax_code) => Some(a.tax_id),
            _ => None,
        });
        match repeated {
            Some(tax_id) => Err(TaxLinesError::Duplicate { tax_id }),
            None => Ok(Self(lines)),
        }
    }

    /// For proofs about totals, where the order doesn't matter and sorting is
    /// slow to reason about.
    #[cfg(kani)]
    pub(crate) const fn in_any_order(lines: Vec<ReceiptTax>) -> Self {
        Self(lines)
    }

    /// The lines in signing order. Send them to FDMS in this order too.
    pub fn lines(&self) -> &[ReceiptTax] {
        &self.0
    }
}

/// How much of a receipt was paid one way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Payment {
    /// The means of payment.
    pub money_type: MoneyType,
    /// The amount, less any change given. Negative on a credit note.
    pub amount: Cents,
}

/// What a receipt links back to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChainLink {
    /// The first receipt of a fiscal day signs no previous hash.
    FirstOfDay,
    /// Any later receipt signs the hash of the one before it.
    After(FiscalHash),
}

/// The fields of a receipt that its hash covers (§13.2.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptFields {
    /// The signing device.
    pub device_id: DeviceId,
    /// Invoice, credit note or debit note.
    pub receipt_type: ReceiptType,
    /// The currency of every amount.
    pub currency: Currency,
    /// The receipt's place in the life of the device.
    pub global_no: ReceiptGlobalNo,
    /// When the receipt was issued.
    pub date: LocalDateTime,
    /// The total. Negative on a credit note.
    pub total: Cents,
    /// The tax summary.
    pub taxes: ReceiptTaxes,
    /// The receipt before this one.
    pub previous: ChainLink,
}

/// Appends to a string, which cannot fail.
macro_rules! push {
    ($out:expr, $($arg:tt)*) => {
        let _ = write!($out, $($arg)*);
    };
}
pub(crate) use push;

/// Writes a rate, or nothing when exempt.
pub(crate) fn push_percent(out: &mut String, percent: Option<TaxPercent>) {
    if let Some(percent) = percent {
        push!(out, "{percent}");
    }
}

impl ReceiptFields {
    /// The exact text that is hashed. Useful when FDMS rejects a signature.
    pub fn signing_string(&self) -> String {
        let mut out = String::new();
        push!(
            out,
            "{}{}{}{}{}{}",
            self.device_id,
            self.receipt_type.signing_name(),
            self.currency,
            self.global_no,
            self.date,
            self.total.get(),
        );
        for line in self.taxes.lines() {
            out.push_str(line.tax_code.as_ref().map_or("", TaxCode::as_str));
            push_percent(&mut out, line.tax_percent);
            push!(
                out,
                "{}{}",
                line.tax_amount.get(),
                line.sales_amount_with_tax.get()
            );
        }
        if let ChainLink::After(hash) = self.previous {
            push!(out, "{hash}");
        }
        out
    }

    /// The receipt hash: what the device signs, and what the next receipt of
    /// the day links to.
    pub fn hash(&self) -> FiscalHash {
        FiscalHash::of(&self.signing_string())
    }
}

/// What FDMS signs when it accepts a receipt in online mode (§13.2.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FdmsReceiptAcknowledgement {
    /// The signature the device submitted.
    pub device_signature: DeviceSignature,
    /// The ID FDMS gave the receipt.
    pub receipt_id: i64,
    /// When FDMS signed it.
    pub server_date: LocalDateTime,
}

impl FdmsReceiptAcknowledgement {
    /// The hash to check `receiptServerSignature` against.
    pub fn hash(&self) -> FiscalHash {
        FiscalHash::of(&format!(
            "{}{}{}",
            self.device_signature, self.receipt_id, self.server_date
        ))
    }
}
