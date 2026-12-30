//! The JSON that FDMS takes (§4.6 and §4.7), and reading it back.
//!
//! The saved request is the record of a receipt. Everything about it is read
//! from there, so what Tela checks is what it sends. The fields follow
//! ZIMRA's Swagger file, which refuses any it doesn't list.

use core::fmt;

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use tela_fiscal_core::{
    ChainLink, CheckedReceipt, CounterKey, DeviceId, DeviceSignature, FiscalDay, FiscalDayNo,
    FiscalHash, LineKind, LinePrices, LocalDateTime, Payment, ReceiptCounter, ReceiptFields,
    ReceiptGlobalNo, ReceiptKind, ReceiptTax, ReceiptTaxes, TaxId,
};

use crate::storage::StorageError;

/// A decimal written as a JSON number, digit for digit. It never becomes a
/// floating point number.
type Number = Box<RawValue>;

fn number(value: impl fmt::Display) -> Result<Number, serde_json::Error> {
    RawValue::from_string(value.to_string())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OpenDay {
    fiscal_day_no: u32,
    fiscal_day_opened: String,
}

/// The body of openDay.
pub(crate) fn open_day(
    day_no: FiscalDayNo,
    opened_at: LocalDateTime,
) -> Result<String, StorageError> {
    serde_json::to_string(&OpenDay {
        fiscal_day_no: day_no.get(),
        fiscal_day_opened: opened_at.to_string(),
    })
    .map_err(StorageError::new)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CloseDay {
    fiscal_day_no: u32,
    fiscal_day_counters: Vec<Counter>,
    fiscal_day_device_signature: Signature,
    receipt_counter: u32,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Counter {
    fiscal_counter_type: &'static str,
    fiscal_counter_currency: String,
    #[serde(rename = "fiscalCounterTaxID", skip_serializing_if = "Option::is_none")]
    tax_id: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fiscal_counter_tax_percent: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fiscal_counter_money_type: Option<&'static str>,
    fiscal_counter_value: Number,
}

/// The body of closeDay (§4.11), with its counters in signing order. `receipts` is the last receipt's counter, or 0
/// for a day without any.
pub(crate) fn close_day(
    day: &FiscalDay,
    receipts: u32,
    signature: &DeviceSignature,
) -> Result<String, StorageError> {
    let counters = day
        .counters
        .non_zero()
        .map(|(key, value)| {
            Ok(match key {
                CounterKey::ByTax {
                    counter,
                    currency,
                    tax_id,
                    tax_percent,
                } => Counter {
                    fiscal_counter_type: counter.fdms_name(),
                    fiscal_counter_currency: currency.to_string(),
                    tax_id: Some(tax_id.get()),
                    fiscal_counter_tax_percent: tax_percent.map(number).transpose()?,
                    fiscal_counter_money_type: None,
                    fiscal_counter_value: number(value)?,
                },
                CounterKey::Balance {
                    currency,
                    money_type,
                } => Counter {
                    fiscal_counter_type: "BalanceByMoneyType",
                    fiscal_counter_currency: currency.to_string(),
                    tax_id: None,
                    fiscal_counter_tax_percent: None,
                    fiscal_counter_money_type: Some(money_type.fdms_name()),
                    fiscal_counter_value: number(value)?,
                },
            })
        })
        .collect::<Result<Vec<_>, serde_json::Error>>()
        .map_err(StorageError::new)?;
    serde_json::to_string(&CloseDay {
        fiscal_day_no: day.day_no.get(),
        fiscal_day_counters: counters,
        fiscal_day_device_signature: Signature {
            hash: day.hash().to_string(),
            signature: signature.to_string(),
        },
        receipt_counter: receipts,
    })
    .map_err(StorageError::new)
}

#[derive(Serialize, Deserialize)]
struct SubmitReceipt {
    receipt: Receipt,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Receipt {
    receipt_type: String,
    receipt_currency: String,
    receipt_counter: u32,
    receipt_global_no: u32,
    invoice_no: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    buyer_data: Option<Buyer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    receipt_notes: Option<String>,
    receipt_date: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    credit_debit_note: Option<CreditDebitNote>,
    receipt_lines_tax_inclusive: bool,
    receipt_lines: Vec<Line>,
    receipt_taxes: Vec<Tax>,
    receipt_payments: Vec<Paid>,
    receipt_total: Number,
    receipt_device_signature: Signature,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Buyer {
    buyer_register_name: String,
    #[serde(rename = "buyerTIN")]
    buyer_tin: String,
}

/// Names the original by its numbers, which are known even when it is still in
/// the queue. FDMS's own ID for it is not.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreditDebitNote {
    #[serde(rename = "deviceID")]
    device_id: u32,
    receipt_global_no: u32,
    fiscal_day_no: u32,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Line {
    receipt_line_type: String,
    receipt_line_no: usize,
    #[serde(rename = "receiptLineHSCode", skip_serializing_if = "Option::is_none")]
    hs_code: Option<String>,
    receipt_line_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    receipt_line_price: Option<Number>,
    receipt_line_quantity: Number,
    receipt_line_total: Number,
    #[serde(skip_serializing_if = "Option::is_none")]
    tax_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tax_percent: Option<Number>,
    #[serde(rename = "taxID")]
    tax_id: u32,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Tax {
    #[serde(skip_serializing_if = "Option::is_none")]
    tax_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tax_percent: Option<Number>,
    #[serde(rename = "taxID")]
    tax_id: u32,
    tax_amount: Number,
    sales_amount_with_tax: Number,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Paid {
    money_type_code: String,
    payment_amount: Number,
}

#[derive(Serialize, Deserialize)]
struct Signature {
    hash: String,
    signature: String,
}

pub(crate) const fn line_kind(kind: LineKind) -> &'static str {
    match kind {
        LineKind::Sale => "Sale",
        LineKind::Discount => "Discount",
    }
}

/// The receipt that a note changes, as FDMS needs it named.
pub(crate) struct OriginalNumbers {
    pub(crate) global_no: ReceiptGlobalNo,
    pub(crate) day_no: FiscalDayNo,
}

/// The body of submitReceipt.
pub(crate) fn submit_receipt(
    checked: &CheckedReceipt,
    fields: &ReceiptFields,
    counter: ReceiptCounter,
    original: Option<&OriginalNumbers>,
    signature: &DeviceSignature,
) -> Result<String, StorageError> {
    build(checked, fields, counter, original, signature)
        .and_then(|receipt| serde_json::to_string(&SubmitReceipt { receipt }))
        .map_err(StorageError::new)
}

fn build(
    checked: &CheckedReceipt,
    fields: &ReceiptFields,
    counter: ReceiptCounter,
    original: Option<&OriginalNumbers>,
    signature: &DeviceSignature,
) -> Result<Receipt, serde_json::Error> {
    let draft = checked.draft();
    let taxes = fields.taxes.lines();
    let lines = (1..)
        .zip(&draft.lines)
        .map(|(line_no, line)| {
            // Every line was added into one of the taxes, so this finds its rate.
            let percent = taxes
                .iter()
                .find(|tax| tax.tax_id == line.tax_id && tax.tax_code == line.tax_code)
                .and_then(|tax| tax.tax_percent);
            Ok(Line {
                receipt_line_type: line_kind(line.kind).to_owned(),
                receipt_line_no: line_no,
                hs_code: line.hs_code.as_ref().map(|code| code.as_str().to_owned()),
                receipt_line_name: line.name.as_str().to_owned(),
                receipt_line_price: line.price.map(number).transpose()?,
                receipt_line_quantity: number(line.quantity)?,
                receipt_line_total: number(line.total)?,
                tax_code: line.tax_code.as_ref().map(|code| code.as_str().to_owned()),
                tax_percent: percent.map(number).transpose()?,
                tax_id: line.tax_id.get(),
            })
        })
        .collect::<Result<_, serde_json::Error>>()?;
    let taxes = taxes
        .iter()
        .map(|tax| {
            Ok(Tax {
                tax_code: tax.tax_code.as_ref().map(|code| code.as_str().to_owned()),
                tax_percent: tax.tax_percent.map(number).transpose()?,
                tax_id: tax.tax_id.get(),
                tax_amount: number(tax.tax_amount)?,
                sales_amount_with_tax: number(tax.sales_amount_with_tax)?,
            })
        })
        .collect::<Result<_, serde_json::Error>>()?;
    let payments = draft
        .payments
        .iter()
        .map(|payment| {
            Ok(Paid {
                money_type_code: payment.money_type.fdms_name().to_owned(),
                payment_amount: number(payment.amount)?,
            })
        })
        .collect::<Result<_, serde_json::Error>>()?;
    Ok(Receipt {
        receipt_type: fields.receipt_type.fdms_name().to_owned(),
        receipt_currency: fields.currency.to_string(),
        receipt_counter: counter.get(),
        receipt_global_no: fields.global_no.get(),
        invoice_no: draft.invoice_no.as_str().to_owned(),
        buyer_data: draft.buyer.as_ref().map(|buyer| Buyer {
            buyer_register_name: buyer.name.as_str().to_owned(),
            buyer_tin: buyer.tin.as_str().to_owned(),
        }),
        receipt_notes: match &draft.kind {
            ReceiptKind::FiscalInvoice => None,
            ReceiptKind::CreditNote(change) | ReceiptKind::DebitNote(change) => {
                Some(change.notes.clone())
            }
        },
        receipt_date: fields.date.to_string(),
        credit_debit_note: original.map(|original| CreditDebitNote {
            device_id: fields.device_id.get(),
            receipt_global_no: original.global_no.get(),
            fiscal_day_no: original.day_no.get(),
        }),
        receipt_lines_tax_inclusive: draft.prices == LinePrices::TaxInclusive,
        receipt_lines: lines,
        receipt_taxes: taxes,
        receipt_payments: payments,
        receipt_total: number(fields.total)?,
        receipt_device_signature: Signature {
            hash: fields.hash().to_string(),
            signature: signature.to_string(),
        },
    })
}

/// A saved request, read back.
pub(crate) struct ReadReceipt {
    /// What was signed. The link is not in the request, so the caller gives it.
    pub(crate) fields: ReceiptFields,
    pub(crate) counter: ReceiptCounter,
    pub(crate) payments: Vec<Payment>,
    pub(crate) hash: FiscalHash,
    pub(crate) signature: DeviceSignature,
}

/// Reads a saved submitReceipt request. `None` if any of it is not valid.
pub(crate) fn read_receipt(
    device_id: DeviceId,
    previous: ChainLink,
    request: &str,
) -> Option<ReadReceipt> {
    let SubmitReceipt { receipt } = serde_json::from_str(request).ok()?;
    let taxes = receipt
        .receipt_taxes
        .iter()
        .map(|tax| {
            Some(ReceiptTax {
                tax_id: TaxId::new(tax.tax_id).ok()?,
                tax_code: match &tax.tax_code {
                    Some(code) => Some(code.parse().ok()?),
                    None => None,
                },
                tax_percent: match &tax.tax_percent {
                    Some(percent) => Some(percent.get().parse().ok()?),
                    None => None,
                },
                tax_amount: tax.tax_amount.get().parse().ok()?,
                sales_amount_with_tax: tax.sales_amount_with_tax.get().parse().ok()?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let payments = receipt
        .receipt_payments
        .iter()
        .map(|payment| {
            Some(Payment {
                money_type: payment.money_type_code.parse().ok()?,
                amount: payment.payment_amount.get().parse().ok()?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(ReadReceipt {
        fields: ReceiptFields {
            device_id,
            receipt_type: receipt.receipt_type.parse().ok()?,
            currency: receipt.receipt_currency.parse().ok()?,
            global_no: ReceiptGlobalNo::new(receipt.receipt_global_no).ok()?,
            date: receipt.receipt_date.parse().ok()?,
            total: receipt.receipt_total.get().parse().ok()?,
            taxes: ReceiptTaxes::new(taxes).ok()?,
            previous,
        },
        counter: ReceiptCounter::new(receipt.receipt_counter).ok()?,
        payments,
        hash: receipt.receipt_device_signature.hash.parse().ok()?,
        signature: receipt.receipt_device_signature.signature.parse().ok()?,
    })
}
