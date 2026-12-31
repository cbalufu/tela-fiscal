//! Fiscal day counters (§6).

#[cfg(kani)]
use self::proofs::BTreeMap;
#[cfg(not(kani))]
use std::collections::BTreeMap;

use crate::receipt::{Payment, ReceiptTaxes};
use crate::types::{Cents, Currency, MoneyType, ReceiptType, TaxId, TaxPercent};

/// A counter kept per tax. Declared in the order of §5.4.4, which is the order
/// signed data sorts by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TaxCounter {
    /// Invoice sales, including tax.
    SaleByTax,
    /// Tax on invoice sales.
    SaleTaxByTax,
    /// Credit notes, including tax. Negative.
    CreditNoteByTax,
    /// Tax on credit notes. Negative.
    CreditNoteTaxByTax,
    /// Debit notes, including tax.
    DebitNoteByTax,
    /// Tax on debit notes.
    DebitNoteTaxByTax,
}

impl TaxCounter {
    /// The uppercase name used in signed data.
    pub const fn signing_name(self) -> &'static str {
        match self {
            Self::SaleByTax => "SALEBYTAX",
            Self::SaleTaxByTax => "SALETAXBYTAX",
            Self::CreditNoteByTax => "CREDITNOTEBYTAX",
            Self::CreditNoteTaxByTax => "CREDITNOTETAXBYTAX",
            Self::DebitNoteByTax => "DEBITNOTEBYTAX",
            Self::DebitNoteTaxByTax => "DEBITNOTETAXBYTAX",
        }
    }

    /// The name used in requests to FDMS.
    pub const fn fdms_name(self) -> &'static str {
        match self {
            Self::SaleByTax => "SaleByTax",
            Self::SaleTaxByTax => "SaleTaxByTax",
            Self::CreditNoteByTax => "CreditNoteByTax",
            Self::CreditNoteTaxByTax => "CreditNoteTaxByTax",
            Self::DebitNoteByTax => "DebitNoteByTax",
            Self::DebitNoteTaxByTax => "DebitNoteTaxByTax",
        }
    }

    /// The counters a receipt changes: its sales, then its tax.
    const fn pair(receipt_type: ReceiptType) -> (Self, Self) {
        match receipt_type {
            ReceiptType::FiscalInvoice => (Self::SaleByTax, Self::SaleTaxByTax),
            ReceiptType::CreditNote => (Self::CreditNoteByTax, Self::CreditNoteTaxByTax),
            ReceiptType::DebitNote => (Self::DebitNoteByTax, Self::DebitNoteTaxByTax),
        }
    }
}

/// Which counter a value belongs to.
///
/// The variants and their fields are declared in signing order, so the derived
/// ordering is the order written in §13.3.1: counter type, then currency, then
/// tax ID or money type. ZIMRA's own sample puts currency last instead; see
/// open question 2 in DESIGN.md.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CounterKey {
    /// A total for one tax in one currency.
    ByTax {
        /// Which total.
        counter: TaxCounter,
        /// Its currency.
        currency: Currency,
        /// Which tax.
        tax_id: TaxId,
        /// The rate, or `None` when exempt.
        tax_percent: Option<TaxPercent>,
    },
    /// Money taken one way in one currency: `BalanceByMoneyType`.
    Balance {
        /// Its currency.
        currency: Currency,
        /// The means of payment.
        money_type: MoneyType,
    },
}

/// A receipt that would leave the counters wrong. Nothing was counted.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CounterError {
    /// FDMS rule RCPT018.
    #[error("a receipt needs at least one payment")]
    NoPayments,
    /// FDMS rules RCPT038 and RCPT039 together.
    #[error("payments of {paid} do not match tax lines of {taxed}")]
    PaymentsDoNotMatchTaxes {
        /// The sum of the payments.
        paid: Cents,
        /// The sum of the tax lines, including tax.
        taxed: Cents,
    },
    /// FDMS rules RCPT028 and RCPT040.
    #[error("a credit note must not have positive payments, nor any other receipt negative ones")]
    WrongSign,
    /// An amount no real shop reaches.
    #[error("an amount is too large to count")]
    Overflow,
}

/// The totals of one fiscal day.
///
/// Always built from receipts, so the totals by tax and the totals by money
/// type agree. Start a new one for each day.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DayCounters(BTreeMap<CounterKey, Cents>);

impl DayCounters {
    /// A day with no receipts.
    pub fn new() -> Self {
        Self::default()
    }

    /// Counts one receipt, or changes nothing and says why.
    pub fn add_receipt(
        &mut self,
        receipt_type: ReceiptType,
        currency: Currency,
        taxes: &ReceiptTaxes,
        payments: &[Payment],
    ) -> Result<(), CounterError> {
        if payments.is_empty() {
            return Err(CounterError::NoPayments);
        }
        let wrong_sign = |amount: Cents| match receipt_type {
            ReceiptType::CreditNote => amount > Cents::ZERO,
            ReceiptType::FiscalInvoice | ReceiptType::DebitNote => amount < Cents::ZERO,
        };
        if payments.iter().any(|p| wrong_sign(p.amount)) {
            return Err(CounterError::WrongSign);
        }

        let taxed = Cents::checked_sum(taxes.lines().iter().map(|t| t.sales_amount_with_tax))
            .ok_or(CounterError::Overflow)?;
        let paid =
            Cents::checked_sum(payments.iter().map(|p| p.amount)).ok_or(CounterError::Overflow)?;
        if paid != taxed {
            return Err(CounterError::PaymentsDoNotMatchTaxes { paid, taxed });
        }

        // Work on a copy so that an overflow half way through counts nothing.
        let mut updated = self.0.clone();
        let mut add = |key, amount| {
            let value = updated.entry(key).or_default();
            *value = value.checked_add(amount).ok_or(CounterError::Overflow)?;
            Ok(())
        };
        let (sales, tax) = TaxCounter::pair(receipt_type);
        for line in taxes.lines() {
            let key = |counter| CounterKey::ByTax {
                counter,
                currency,
                tax_id: line.tax_id,
                tax_percent: line.tax_percent,
            };
            add(key(sales), line.sales_amount_with_tax)?;
            add(key(tax), line.tax_amount)?;
        }
        for payment in payments {
            let key = CounterKey::Balance {
                currency,
                money_type: payment.money_type,
            };
            add(key, payment.amount)?;
        }
        self.0 = updated;
        Ok(())
    }

    /// The counters to sign and send, in signing order. FDMS refuses counters
    /// that are zero, so they are left out.
    pub fn non_zero(&self) -> impl Iterator<Item = (CounterKey, Cents)> + '_ {
        self.0
            .iter()
            .map(|(key, value)| (*key, *value))
            .filter(|(_, value)| *value != Cents::ZERO)
    }
}

#[cfg(kani)]
#[path = "proofs/day_totals.rs"]
mod proofs;
