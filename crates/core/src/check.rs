//! Refusing a bad receipt before it takes a number.
//!
//! FDMS stores a receipt that breaks a Red rule in §8.2.1 and then refuses to
//! close the day automatically. It can't be withdrawn, so it has to be caught
//! here. A [`ReceiptDraft`] says what was sold and how it was paid.
//! [`ReceiptDraft::check`] works out the tax and totals, and returns either a
//! [`CheckedReceipt`] or every [`Problem`] found.
//!
//! These rules need something this crate doesn't have, so the engine keeps them:
//! the currency list (RCPT010), numbering (RCPT011, RCPT012), unique invoice
//! numbers (RCPT013), finding the original (RCPT032), and FDMS's own clock
//! (RCPT031). [`receipt_date`](crate::receipt_date) covers RCPT030, and
//! [`sign`](crate::sign) covers RCPT020.

use core::fmt;
use std::collections::BTreeMap;

use crate::amounts::{Price, Quantity, tax_on, tax_within};
use crate::receipt::{ChainLink, Payment, ReceiptFields, ReceiptTax, ReceiptTaxes};
use crate::types::{
    BuyerName, BuyerTin, Cents, Currency, DeviceId, HsCode, InvoiceNo, LineName, LocalDate,
    LocalDateTime, ReceiptGlobalNo, ReceiptType, TaxCode, TaxId, TaxPercent,
};

/// How long after a receipt a note can still change it (RCPT033).
const NOTE_WITHIN_MONTHS: u32 = 12;

/// A tax the taxpayer can use, from the FDMS config.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApplicableTax {
    /// The ID that receipts refer to.
    pub id: TaxId,
    /// The rate, or `None` when exempt.
    pub percent: Option<TaxPercent>,
    /// The first day it can be used.
    pub valid_from: LocalDate,
    /// The last day it can be used, if there is one.
    pub valid_till: Option<LocalDate>,
}

/// What the checks need from the FDMS config (§4.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FiscalConfig {
    /// The taxpayer's own TIN.
    pub seller_tin: String,
    /// Whether the taxpayer pays VAT, which FDMS shows by sending a VAT number.
    pub vat_payer: bool,
    /// The taxes the taxpayer can use.
    pub taxes: Vec<ApplicableTax>,
}

/// The fiscal day a receipt will belong to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenDay {
    /// When it was opened.
    pub opened: LocalDateTime,
    /// `taxPayerDayMaxHrs` from the FDMS config.
    pub max_hours: u32,
}

/// Whether a line adds to the receipt or takes away from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    /// Goods or a service.
    Sale,
    /// Money off. Its amounts have the opposite sign to a sale's.
    Discount,
}

/// One line of a receipt. Amounts are negative on a credit note's sale lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptLine {
    /// Sale or discount.
    pub kind: LineKind,
    /// What was sold.
    pub name: LineName,
    /// The product code. A VAT payer must give one.
    pub hs_code: Option<HsCode>,
    /// The price of one item. Leave it out when several are sold for one price,
    /// such as three for a dollar.
    pub price: Option<Price>,
    /// How much was sold.
    pub quantity: Quantity,
    /// The line total. With a price, use [`Price::times`] to work it out.
    pub total: Cents,
    /// Which tax applies. Its rate comes from the config.
    pub tax_id: TaxId,
    /// The printed tax code. Give one on every line or on none.
    pub tax_code: Option<TaxCode>,
}

/// Whether line prices already contain the tax.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinePrices {
    /// Tax is part of each price.
    TaxInclusive,
    /// Tax is added on top.
    TaxExclusive,
}

/// Who bought, when the receipt says so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Buyer {
    /// The registered name.
    pub name: BuyerName,
    /// The taxpayer number.
    pub tin: BuyerTin,
}

/// The receipt that a credit or debit note changes. Take this from the stored
/// receipt, never from what a user typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Original {
    /// When it was issued.
    pub date: LocalDateTime,
    /// Its currency.
    pub currency: Currency,
    /// Its total, less earlier credit notes, plus earlier debit notes.
    pub remaining: Cents,
    /// The taxes it used, with the rates it used them at.
    pub taxes: Vec<(TaxId, Option<TaxPercent>)>,
}

/// What a credit or debit note adds to an ordinary receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adjustment {
    /// The receipt being changed.
    pub original: Original,
    /// Why (RCPT034).
    pub notes: String,
}

/// The kind of receipt. A note always has an original, and an invoice never
/// does (RCPT015, RCPT029).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReceiptKind {
    /// An ordinary sale.
    FiscalInvoice,
    /// Gives money back on an earlier receipt.
    CreditNote(Adjustment),
    /// Charges more on an earlier receipt.
    DebitNote(Adjustment),
}

impl ReceiptKind {
    /// The type without its details.
    pub const fn receipt_type(&self) -> ReceiptType {
        match self {
            Self::FiscalInvoice => ReceiptType::FiscalInvoice,
            Self::CreditNote(_) => ReceiptType::CreditNote,
            Self::DebitNote(_) => ReceiptType::DebitNote,
        }
    }

    const fn adjustment(&self) -> Option<&Adjustment> {
        match self {
            Self::FiscalInvoice => None,
            Self::CreditNote(adjustment) | Self::DebitNote(adjustment) => Some(adjustment),
        }
    }
}

/// A receipt as the app describes it, before it has a number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptDraft {
    /// Invoice, credit note or debit note.
    pub kind: ReceiptKind,
    /// The invoice number from the accounting system.
    pub invoice_no: InvoiceNo,
    /// The currency of every amount.
    pub currency: Currency,
    /// Whether the lines include tax.
    pub prices: LinePrices,
    /// What was sold.
    pub lines: Vec<ReceiptLine>,
    /// How it was paid.
    pub payments: Vec<Payment>,
    /// Who bought, if known.
    pub buyer: Option<Buyer>,
}

/// One reason a receipt can't be issued. Lines count from 1.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[allow(missing_docs)] // The messages say it.
pub enum Problem {
    #[error("the receipt has no lines")]
    NoLines,
    #[error("the receipt has no payments")]
    NoPayments,
    #[error("line {line}: a VAT payer must give an HS code")]
    HsCodeMissing { line: usize },
    #[error("line {line}: a VAT payer's zero-rated or exempt line needs an 8-digit HS code")]
    HsCodeTooShort { line: usize },
    #[error("line {line}: the price or total is zero or has the wrong sign")]
    LineSign { line: usize },
    #[error("line {line}: the total is {total}, but price times quantity is {expected}")]
    LineTotal {
        line: usize,
        total: Cents,
        expected: Cents,
    },
    #[error("line {line}: tax ID {tax_id} is not in the FDMS config")]
    UnknownTax { line: usize, tax_id: TaxId },
    #[error("line {line}: tax ID {tax_id} can't be used on this date")]
    TaxNotValid { line: usize, tax_id: TaxId },
    #[error("line {line}: the FDMS config has more than one rate for tax ID {tax_id} on this date")]
    AmbiguousTax { line: usize, tax_id: TaxId },
    #[error("line {line}: the taxpayer is not a VAT payer, so can't charge VAT")]
    NotVatPayer { line: usize },
    #[error("line {line}: the original receipt doesn't use this tax at this rate")]
    TaxNotOnOriginal { line: usize },
    #[error("some lines have a tax code and some don't")]
    MixedTaxCodes,
    #[error("payment {payment}: the amount has the wrong sign")]
    PaymentSign { payment: usize },
    #[error("the payments add up to {paid}, but the total is {total}")]
    PaymentsTotal { paid: Cents, total: Cents },
    #[error("the total is {total}, which has the wrong sign")]
    TotalSign { total: Cents },
    #[error("a credit or debit note must say why it was issued")]
    NotesMissing,
    #[error("the original receipt is in {original}")]
    CurrencyDiffers { original: Currency },
    #[error("the original receipt is more than 12 months old")]
    OriginalTooOld,
    #[error("the credit note is for more than the {remaining} left on the original receipt")]
    CreditTooLarge { remaining: Cents },
    #[error("the receipt is not dated after the fiscal day was opened")]
    BeforeDayOpened,
    #[error("the fiscal day has been open for more than {max_hours} hours; close it first")]
    DayTooLong { max_hours: u32 },
    #[error("the buyer has the seller's own TIN")]
    BuyerIsSeller,
    #[error("the amounts are too large to add up")]
    TooLarge,
}

impl Problem {
    /// The FDMS rule this would break, or `None` where the spec gives no code.
    pub const fn rule(&self) -> Option<&'static str> {
        Some(match self {
            Self::NoLines => "RCPT016",
            Self::NoPayments => "RCPT018",
            Self::HsCodeMissing { .. } => "RCPT047",
            Self::HsCodeTooShort { .. } => "RCPT048",
            Self::LineSign { .. } => "RCPT022",
            Self::LineTotal { .. } => "RCPT024",
            Self::UnknownTax { .. } | Self::TaxNotValid { .. } | Self::AmbiguousTax { .. } => {
                "RCPT025"
            }
            Self::NotVatPayer { .. } => "RCPT021",
            Self::TaxNotOnOriginal { .. } => "RCPT036",
            Self::PaymentSign { .. } => "RCPT028",
            Self::PaymentsTotal { .. } => "RCPT039",
            Self::TotalSign { .. } => "RCPT040",
            Self::NotesMissing => "RCPT034",
            Self::CurrencyDiffers { .. } => "RCPT042",
            Self::OriginalTooOld => "RCPT033",
            Self::CreditTooLarge { .. } => "RCPT035",
            Self::BeforeDayOpened => "RCPT014",
            Self::DayTooLong { .. } => "RCPT041",
            Self::MixedTaxCodes | Self::BuyerIsSeller | Self::TooLarge => return None,
        })
    }
}

/// Everything wrong with a receipt. Never empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problems(Vec<Problem>);

impl Problems {
    /// The problems, in the order they were found.
    pub fn as_slice(&self) -> &[Problem] {
        &self.0
    }
}

impl fmt::Display for Problems {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, problem) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str("; ")?;
            }
            write!(f, "{problem}")?;
            if let Some(rule) = problem.rule() {
                write!(f, " ({rule})")?;
            }
        }
        Ok(())
    }
}

impl std::error::Error for Problems {}

/// A receipt that passed every check, with its tax and total worked out. It can
/// only come from [`ReceiptDraft::check`], and can't be changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedReceipt {
    draft: ReceiptDraft,
    date: LocalDateTime,
    total: Cents,
    taxes: ReceiptTaxes,
}

impl CheckedReceipt {
    /// What the app asked for.
    pub const fn draft(&self) -> &ReceiptDraft {
        &self.draft
    }

    /// The date it was checked for, and will be signed with.
    pub const fn date(&self) -> LocalDateTime {
        self.date
    }

    /// The receipt total.
    pub const fn total(&self) -> Cents {
        self.total
    }

    /// The tax summary.
    pub const fn taxes(&self) -> &ReceiptTaxes {
        &self.taxes
    }

    /// Gives the receipt its number and place in the chain, ready to sign.
    pub fn number(
        &self,
        device_id: DeviceId,
        global_no: ReceiptGlobalNo,
        previous: ChainLink,
    ) -> ReceiptFields {
        ReceiptFields {
            device_id,
            receipt_type: self.draft.kind.receipt_type(),
            currency: self.draft.currency,
            global_no,
            date: self.date,
            total: self.total,
            taxes: self.taxes.clone(),
            previous,
        }
    }
}

impl ReceiptDraft {
    /// Works out the tax and total, and checks the receipt against FDMS's rules.
    ///
    /// `date` is the one it will be signed with, from
    /// [`receipt_date`](crate::receipt_date).
    pub fn check(
        self,
        date: LocalDateTime,
        config: &FiscalConfig,
        day: &OpenDay,
    ) -> Result<CheckedReceipt, Problems> {
        let mut problems = Vec::new();
        self.check_day(date, day, &mut problems);
        self.check_note(date, &mut problems);
        if let Some(buyer) = &self.buyer
            && buyer.tin.as_str() == config.seller_tin
        {
            problems.push(Problem::BuyerIsSeller);
        }

        self.check_payments(&mut problems);

        let percents = self.check_lines(date, config, &mut problems);
        // Without a rate for every line, a total would be wrong or misleading.
        let summary = percents.map(|percents| self.summarise(&percents));
        match summary {
            Some(Some((total, taxes))) => {
                self.check_total(total, &mut problems);
                if problems.is_empty() {
                    return Ok(CheckedReceipt {
                        draft: self,
                        date,
                        total,
                        taxes,
                    });
                }
            }
            Some(None) if !self.lines.is_empty() => problems.push(Problem::TooLarge),
            _ => {}
        }
        Err(Problems(problems))
    }

    const fn is_credit(&self) -> bool {
        matches!(self.kind, ReceiptKind::CreditNote(_))
    }

    /// 1 for money coming in on this kind of receipt, -1 for money going out.
    const fn direction(&self, amount: i64) -> i64 {
        let sign = amount.signum();
        if self.is_credit() {
            sign.wrapping_neg()
        } else {
            sign
        }
    }

    fn check_day(&self, date: LocalDateTime, day: &OpenDay, problems: &mut Vec<Problem>) {
        if date <= day.opened {
            problems.push(Problem::BeforeDayOpened);
        }
        let longest = i64::from(day.max_hours).saturating_mul(3600);
        if date.seconds_since(day.opened) > longest {
            problems.push(Problem::DayTooLong {
                max_hours: day.max_hours,
            });
        }
    }

    fn check_note(&self, date: LocalDateTime, problems: &mut Vec<Problem>) {
        let Some(Adjustment { original, notes }) = self.kind.adjustment() else {
            return;
        };
        if notes.trim().is_empty() {
            problems.push(Problem::NotesMissing);
        }
        if original.currency != self.currency {
            problems.push(Problem::CurrencyDiffers {
                original: original.currency,
            });
        }
        if date
            .months_earlier(NOTE_WITHIN_MONTHS)
            .is_some_and(|earliest| original.date < earliest)
        {
            problems.push(Problem::OriginalTooOld);
        }
    }

    /// Checks each line and finds its rate. `None` if any rate is unknown.
    fn check_lines(
        &self,
        date: LocalDateTime,
        config: &FiscalConfig,
        problems: &mut Vec<Problem>,
    ) -> Option<Vec<Option<TaxPercent>>> {
        if self.lines.is_empty() {
            problems.push(Problem::NoLines);
        }
        let with_code = self.lines.iter().filter(|l| l.tax_code.is_some()).count();
        if with_code != 0 && with_code != self.lines.len() {
            problems.push(Problem::MixedTaxCodes);
        }
        let mut percents = Vec::with_capacity(self.lines.len());
        for (number, line) in (1..).zip(&self.lines) {
            self.check_line_amounts(number, line, problems);
            match rate(line.tax_id, date.date(), config, number) {
                Ok(percent) => {
                    self.check_line_tax(number, line, percent, config, problems);
                    percents.push(percent);
                }
                Err(problem) => problems.push(problem),
            }
        }
        (percents.len() == self.lines.len()).then_some(percents)
    }

    fn check_line_amounts(&self, number: usize, line: &ReceiptLine, problems: &mut Vec<Problem>) {
        // The spec gives no sign for a discount on a note. This follows from
        // what a discount is: the opposite of the sale lines beside it.
        let expected = match line.kind {
            LineKind::Sale => 1,
            LineKind::Discount => -1,
        };
        let total = self.direction(line.total.get());
        let price = line.price.map(|price| self.direction(price.sign()));
        // A tiny price can round to a total of zero, but can't be zero itself.
        if price.is_some_and(|sign| sign != expected) || (total != 0 && total != expected) {
            problems.push(Problem::LineSign { line: number });
        }
        match line.price.map(|price| price.times(line.quantity)) {
            Some(Some(expected)) if expected != line.total => problems.push(Problem::LineTotal {
                line: number,
                total: line.total,
                expected,
            }),
            Some(None) => problems.push(Problem::TooLarge),
            _ => {}
        }
    }

    fn check_line_tax(
        &self,
        number: usize,
        line: &ReceiptLine,
        percent: Option<TaxPercent>,
        config: &FiscalConfig,
        problems: &mut Vec<Problem>,
    ) {
        let charges_tax = percent.is_some_and(|p| p.hundredths() > 0);
        let on_original = self
            .kind
            .adjustment()
            .map(|a| a.original.taxes.contains(&(line.tax_id, percent)));
        if on_original == Some(false) {
            problems.push(Problem::TaxNotOnOriginal { line: number });
        }
        if config.vat_payer {
            match &line.hs_code {
                None => problems.push(Problem::HsCodeMissing { line: number }),
                Some(code) if !charges_tax && code.as_str().len() != 8 => {
                    problems.push(Problem::HsCodeTooShort { line: number });
                }
                Some(_) => {}
            }
        } else if charges_tax && on_original != Some(true) {
            // RCPT036 lets a note repeat VAT from the original receipt.
            problems.push(Problem::NotVatPayer { line: number });
        }
    }

    /// The total and tax summary. Tax is worked out once for each tax, on the
    /// sum of its lines, as RCPT026 describes. `None` if an amount is out of
    /// range or there are no lines.
    fn summarise(&self, percents: &[Option<TaxPercent>]) -> Option<(Cents, ReceiptTaxes)> {
        let mut sums: BTreeMap<(TaxId, Option<&TaxCode>, Option<TaxPercent>), Cents> =
            BTreeMap::new();
        for (line, percent) in self.lines.iter().zip(percents) {
            let sum = sums
                .entry((line.tax_id, line.tax_code.as_ref(), *percent))
                .or_default();
            *sum = sum.checked_add(line.total)?;
        }
        let taxes = sums
            .into_iter()
            .map(|((tax_id, tax_code, tax_percent), sum)| {
                let rate = tax_percent.unwrap_or(TaxPercent::ZERO);
                let (tax_amount, sales_amount_with_tax) = match self.prices {
                    LinePrices::TaxInclusive => (tax_within(sum, rate)?, sum),
                    LinePrices::TaxExclusive => {
                        let tax = tax_on(sum, rate)?;
                        (tax, sum.checked_add(tax)?)
                    }
                };
                Some(ReceiptTax {
                    tax_id,
                    tax_code: tax_code.cloned(),
                    tax_percent,
                    tax_amount,
                    sales_amount_with_tax,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let total = Cents::checked_sum(taxes.iter().map(|tax| tax.sales_amount_with_tax))?;
        Some((total, ReceiptTaxes::new(taxes).ok()?))
    }

    fn check_payments(&self, problems: &mut Vec<Problem>) {
        if self.payments.is_empty() {
            problems.push(Problem::NoPayments);
        }
        for (number, payment) in (1..).zip(&self.payments) {
            if self.direction(payment.amount.get()) < 0 {
                problems.push(Problem::PaymentSign { payment: number });
            }
        }
    }

    fn check_total(&self, total: Cents, problems: &mut Vec<Problem>) {
        if self.direction(total.get()) < 0 {
            problems.push(Problem::TotalSign { total });
        }
        if let ReceiptKind::CreditNote(Adjustment { original, .. }) = &self.kind
            && original
                .remaining
                .checked_add(total)
                .is_none_or(|left| left < Cents::ZERO)
        {
            problems.push(Problem::CreditTooLarge {
                remaining: original.remaining,
            });
        }
        match Cents::checked_sum(self.payments.iter().map(|payment| payment.amount)) {
            Some(paid) if paid != total && !self.payments.is_empty() => {
                problems.push(Problem::PaymentsTotal { paid, total })
            }
            Some(_) => {}
            None => problems.push(Problem::TooLarge),
        }
    }
}

/// The rate of a tax on a date.
fn rate(
    tax_id: TaxId,
    date: LocalDate,
    config: &FiscalConfig,
    line: usize,
) -> Result<Option<TaxPercent>, Problem> {
    let mut known = false;
    let mut found = None;
    for tax in config.taxes.iter().filter(|tax| tax.id == tax_id) {
        known = true;
        if date < tax.valid_from || tax.valid_till.is_some_and(|last| date > last) {
            continue;
        }
        if found.is_some_and(|percent| percent != tax.percent) {
            return Err(Problem::AmbiguousTax { line, tax_id });
        }
        found = Some(tax.percent);
    }
    match found {
        Some(percent) => Ok(percent),
        None if known => Err(Problem::TaxNotValid { line, tax_id }),
        None => Err(Problem::UnknownTax { line, tax_id }),
    }
}
