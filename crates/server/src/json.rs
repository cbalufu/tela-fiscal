//! Receipts as the API and `tela submit` read and write them.

use core::str::FromStr;

use serde::{Deserialize, Serialize};
use tela_fiscal_engine::core::{
    Buyer, DeviceId, FiscalDayNo, InvalidValue, LineKind, LinePrices, Payment, Price, Quantity,
    ReceiptGlobalNo, ReceiptLine, ReceiptType, TaxId,
};
use tela_fiscal_engine::{Change, ConfigInUse, NewReceipt, NewReceiptKind, SavedReceipt};

use crate::files::without_mark;
use crate::problem::{ApiError, Code};

type Result<T> = core::result::Result<T, ApiError>;

/// Money is text here, so a JSON number is refused instead of rounded.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Receipt {
    #[serde(rename = "type")]
    kind: String,
    invoice_no: String,
    currency: String,
    tax_inclusive: bool,
    lines: Vec<Line>,
    payments: Vec<Paid>,
    buyer: Option<BuyerDetails>,
    original_receipt_global_no: Option<u32>,
    reason: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Line {
    #[serde(rename = "type", default)]
    kind: LineType,
    name: String,
    hs_code: Option<String>,
    price: Option<String>,
    quantity: String,
    total: Option<String>,
    tax_id: u32,
    tax_code: Option<String>,
}

#[derive(Deserialize, Default)]
enum LineType {
    #[default]
    Sale,
    Discount,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Paid {
    #[serde(rename = "type")]
    kind: String,
    amount: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BuyerDetails {
    name: String,
    tin: String,
}

/// Reads one value, and says where a bad one was. The value isn't repeated.
fn read<T: FromStr<Err = InvalidValue>>(at: &str, value: &str) -> Result<T> {
    value.parse().map_err(|error| wrong(at, &error))
}

fn wrong(at: &str, error: &InvalidValue) -> ApiError {
    ApiError::new(
        Code::InvalidValue,
        format!("{at}: expected {}", error.expected),
    )
}

fn read_some<T: FromStr<Err = InvalidValue>>(
    at: &str,
    value: Option<&String>,
) -> Result<Option<T>> {
    value.map(|value| read(at, value)).transpose()
}

/// Reads a receipt to issue. Whether FDMS would take it is checked later.
pub(crate) fn new_receipt(json: &[u8]) -> Result<NewReceipt> {
    let receipt: Receipt = serde_json::from_slice(without_mark(json))
        .map_err(|error| ApiError::new(Code::InvalidJson, error.to_string()))?;
    let kind = match (
        read("type", &receipt.kind)?,
        receipt.original_receipt_global_no,
        receipt.reason,
    ) {
        (ReceiptType::FiscalInvoice, None, None) => NewReceiptKind::FiscalInvoice,
        (ReceiptType::FiscalInvoice, ..) => {
            return Err(ApiError::new(
                Code::InvalidValue,
                "only a credit or debit note has an originalReceiptGlobalNo and a reason",
            ));
        }
        (note, Some(original), Some(notes)) => {
            let original = ReceiptGlobalNo::new(original)
                .map_err(|error| wrong("originalReceiptGlobalNo", &error))?;
            let change = Change { original, notes };
            if note == ReceiptType::CreditNote {
                NewReceiptKind::CreditNote(change)
            } else {
                NewReceiptKind::DebitNote(change)
            }
        }
        _ => {
            return Err(ApiError::new(
                Code::InvalidValue,
                "a credit or debit note needs an originalReceiptGlobalNo and a reason",
            ));
        }
    };
    Ok(NewReceipt {
        kind,
        invoice_no: read("invoiceNo", &receipt.invoice_no)?,
        currency: read("currency", &receipt.currency)?,
        prices: if receipt.tax_inclusive {
            LinePrices::TaxInclusive
        } else {
            LinePrices::TaxExclusive
        },
        lines: receipt
            .lines
            .iter()
            .zip(1_usize..)
            .map(|(line, no)| new_line(line, no))
            .collect::<Result<_>>()?,
        payments: receipt
            .payments
            .iter()
            .zip(1_usize..)
            .map(|(paid, no)| {
                Ok(Payment {
                    money_type: read(&format!("payment {no} type"), &paid.kind)?,
                    amount: read(&format!("payment {no} amount"), &paid.amount)?,
                })
            })
            .collect::<Result<_>>()?,
        buyer: match receipt.buyer {
            Some(buyer) => Some(Buyer {
                name: read("buyer name", &buyer.name)?,
                tin: read("buyer tin", &buyer.tin)?,
            }),
            None => None,
        },
    })
}

fn new_line(line: &Line, no: usize) -> Result<ReceiptLine> {
    let at = |field: &str| format!("line {no} {field}");
    let price: Option<Price> = read_some(&at("price"), line.price.as_ref())?;
    let quantity: Quantity = read(&at("quantity"), &line.quantity)?;
    let total = match (&line.total, price) {
        (Some(total), _) => read(&at("total"), total)?,
        (None, Some(price)) => price.times(quantity).ok_or_else(|| {
            ApiError::new(
                Code::InvalidValue,
                format!("line {no}: price times quantity is too large"),
            )
        })?,
        (None, None) => {
            return Err(ApiError::new(
                Code::InvalidValue,
                format!("line {no} needs a price, a total or both"),
            ));
        }
    };
    Ok(ReceiptLine {
        kind: match line.kind {
            LineType::Sale => LineKind::Sale,
            LineType::Discount => LineKind::Discount,
        },
        name: read(&at("name"), &line.name)?,
        hs_code: read_some(&at("hsCode"), line.hs_code.as_ref())?,
        price,
        quantity,
        total,
        tax_id: TaxId::new(line.tax_id).map_err(|error| wrong(&at("taxId"), &error))?,
        tax_code: read_some(&at("taxCode"), line.tax_code.as_ref())?,
    })
}

/// A saved receipt, with everything that has to be printed.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Issued {
    state: &'static str,
    fiscal_day_no: u32,
    receipt_counter: u32,
    receipt_global_no: u32,
    receipt_date: String,
    currency: String,
    total: String,
    taxes: Vec<Tax>,
    receipt_hash: String,
    qr_url: String,
    verification_code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    fdms: Option<Answer>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Tax {
    tax_id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    tax_code: Option<String>,
    /// Left out when exempt, which is not the same as zero.
    #[serde(skip_serializing_if = "Option::is_none")]
    tax_percent: Option<String>,
    tax_amount: String,
    sales_amount_with_tax: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Answer {
    receipt_id: i64,
    problems: Vec<Found>,
}

#[derive(Serialize)]
struct Found {
    rule: String,
    color: String,
}

impl From<&SavedReceipt> for Issued {
    fn from(saved: &SavedReceipt) -> Self {
        Self {
            state: saved.state.as_str(),
            fiscal_day_no: saved.day_no.get(),
            receipt_counter: saved.counter.get(),
            receipt_global_no: saved.global_no.get(),
            receipt_date: saved.date.to_string(),
            currency: saved.currency.to_string(),
            total: saved.total.to_string(),
            taxes: saved
                .taxes
                .lines()
                .iter()
                .map(|tax| Tax {
                    tax_id: tax.tax_id.get(),
                    tax_code: tax.tax_code.as_ref().map(|code| code.as_str().to_owned()),
                    tax_percent: tax.tax_percent.map(|percent| percent.to_string()),
                    tax_amount: tax.tax_amount.to_string(),
                    sales_amount_with_tax: tax.sales_amount_with_tax.to_string(),
                })
                .collect(),
            receipt_hash: saved.hash.to_string(),
            qr_url: saved.qr_url.clone(),
            verification_code: saved.verification_code.to_string(),
            fdms: saved.fdms.as_ref().map(|answer| Answer {
                receipt_id: answer.receipt_id,
                problems: answer
                    .problems
                    .iter()
                    .map(|problem| Found {
                        rule: problem.rule.clone(),
                        color: problem.color.clone(),
                    })
                    .collect(),
            }),
        }
    }
}

/// What an app needs from FDMS's config to build and print a receipt. What
/// FDMS didn't send is left out.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Config {
    device_id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    device_serial_no: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fiscal_day_no: Option<u32>,
    seller: Seller,
    taxes: Vec<ListedTax>,
    verification_url: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Seller {
    tin: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    vat_number: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    branch_name: Option<String>,
    address: Address,
    #[serde(skip_serializing_if = "Option::is_none")]
    phone_no: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    email: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Address {
    #[serde(skip_serializing_if = "Option::is_none")]
    house_no: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    street: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    city: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    district: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    province: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ListedTax {
    tax_id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    /// Left out when exempt, as on a receipt.
    #[serde(skip_serializing_if = "Option::is_none")]
    tax_percent: Option<String>,
    valid_from: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    valid_till: Option<String>,
}

impl Config {
    pub(crate) fn new(device: DeviceId, in_use: ConfigInUse) -> Self {
        let ConfigInUse { day_no, config } = in_use;
        let seller = config.seller;
        let address = seller.address;
        Self {
            device_id: device.get(),
            device_serial_no: config.device_serial_no,
            fiscal_day_no: day_no.map(FiscalDayNo::get),
            seller: Seller {
                tin: config.fiscal.seller_tin,
                name: seller.name,
                vat_number: seller.vat_number,
                branch_name: seller.branch_name,
                address: Address {
                    house_no: address.house_no,
                    street: address.street,
                    city: address.city,
                    district: address.district,
                    province: address.province,
                },
                phone_no: seller.phone_no,
                email: seller.email,
            },
            taxes: config
                .taxes
                .into_iter()
                .map(|listed| ListedTax {
                    tax_id: listed.tax.id.get(),
                    name: listed.name,
                    tax_percent: listed.tax.percent.map(|percent| percent.to_string()),
                    valid_from: listed.tax.valid_from.to_string(),
                    valid_till: listed.tax.valid_till.map(|date| date.to_string()),
                })
                .collect(),
            verification_url: config.qr_url,
        }
    }
}
