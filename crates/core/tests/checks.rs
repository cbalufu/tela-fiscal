//! Every receipt rule that is checked before a number is given.

#![allow(clippy::arithmetic_side_effects, clippy::unit_arg)]
use std::error::Error;

use proptest::prelude::*;
use tela_fiscal_core::*;

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

const VAT: u32 = 3;
const ZERO_RATED: u32 = 2;
const EXEMPT: u32 = 1;
const OLD_VAT: u32 = 4;

fn config() -> Result<FiscalConfig> {
    let tax = |id, percent: Option<u32>, till: Option<&str>| -> Result<ApplicableTax> {
        Ok(ApplicableTax {
            id: TaxId::new(id)?,
            percent: percent.map(TaxPercent::from_hundredths).transpose()?,
            valid_from: "2023-01-01".parse()?,
            valid_till: till.map(str::parse).transpose()?,
        })
    };
    Ok(FiscalConfig {
        seller_tin: "1234567890".to_owned(),
        vat_payer: true,
        taxes: vec![
            tax(EXEMPT, None, None)?,
            tax(ZERO_RATED, Some(0), None)?,
            tax(VAT, Some(1500), None)?,
            tax(OLD_VAT, Some(1450), Some("2023-06-30"))?,
        ],
    })
}

fn day() -> Result<OpenDay> {
    Ok(OpenDay {
        opened: "2023-07-03T08:00:00".parse()?,
        max_hours: 24,
    })
}

fn line(tax: u32, price: &str, quantity: &str, total: &str) -> Result<ReceiptLine> {
    Ok(ReceiptLine {
        kind: if price.starts_with('-') {
            LineKind::Discount
        } else {
            LineKind::Sale
        },
        name: "Item".parse()?,
        hs_code: Some("12345678".parse()?),
        price: Some(price.parse()?),
        quantity: quantity.parse()?,
        total: total.parse()?,
        tax_id: TaxId::new(tax)?,
        tax_code: None,
    })
}

fn paid(money_type: MoneyType, amount: &str) -> Result<Payment> {
    Ok(Payment {
        money_type,
        amount: amount.parse()?,
    })
}

/// The invoice printed in §10.1 of the spec, whose amounts are all consistent.
fn invoice() -> Result<ReceiptDraft> {
    Ok(ReceiptDraft {
        kind: ReceiptKind::FiscalInvoice,
        invoice_no: "15/451".parse()?,
        currency: "ZWL".parse()?,
        prices: LinePrices::TaxInclusive,
        lines: vec![
            line(VAT, "13200.00", "1", "13200.00")?,
            line(VAT, "5000.00", "3", "15000.00")?,
            line(ZERO_RATED, "1081.08", "0.555", "600.00")?,
            line(EXEMPT, "2400.00", "1", "2400.00")?,
            line(EXEMPT, "-1200.00", "1", "-1200.00")?,
        ],
        payments: vec![
            paid(MoneyType::Cash, "5000.00")?,
            paid(MoneyType::Card, "25000.00")?,
        ],
        buyer: Some(Buyer {
            name: "Company ABC, Ltd.".parse()?,
            tin: "1987012311".parse()?,
        }),
    })
}

fn adjustment() -> Result<Adjustment> {
    Ok(Adjustment {
        original: Original {
            date: "2023-07-01T10:00:00".parse()?,
            currency: "ZWL".parse()?,
            remaining: "115.00".parse()?,
            taxes: vec![(TaxId::new(VAT)?, Some(TaxPercent::from_hundredths(1500)?))],
        },
        notes: "Returned".to_owned(),
    })
}

/// Gives back 115.00 including 15% VAT.
fn credit_note() -> Result<ReceiptDraft> {
    let mut returned = line(VAT, "-57.50", "2", "-115.00")?;
    returned.kind = LineKind::Sale;
    Ok(ReceiptDraft {
        kind: ReceiptKind::CreditNote(adjustment()?),
        lines: vec![returned],
        payments: vec![paid(MoneyType::Cash, "-115.00")?],
        ..invoice()?
    })
}

fn check(draft: ReceiptDraft) -> Result<std::result::Result<CheckedReceipt, Problems>> {
    Ok(draft.check("2023-07-03T18:48:00".parse()?, &config()?, &day()?))
}

fn taxes_of(receipt: &CheckedReceipt) -> Vec<(u32, String, String)> {
    let lines = receipt.taxes().lines().iter();
    lines
        .map(|t| {
            let sales = t.sales_amount_with_tax.to_string();
            (t.tax_id.get(), t.tax_amount.to_string(), sales)
        })
        .collect()
}

/// The problems found once `break_it` has changed a good receipt.
fn problems(
    good: ReceiptDraft,
    break_it: impl FnOnce(&mut ReceiptDraft) -> Result,
) -> Result<Vec<Problem>> {
    let mut draft = good;
    break_it(&mut draft)?;
    match check(draft)? {
        Ok(_) => Err("the receipt passed".into()),
        Err(problems) => Ok(problems.as_slice().to_vec()),
    }
}

// --- Amounts ------------------------------------------------------------

#[test]
fn the_spec_invoice_gives_the_printed_tax_and_total() -> Result {
    let receipt = check(invoice()?)??;
    assert_eq!(receipt.total().to_string(), "30000.00");
    let expected = [
        (EXEMPT, "0.00", "1200.00"),
        (ZERO_RATED, "0.00", "600.00"),
        (VAT, "3678.26", "28200.00"),
    ];
    assert_eq!(
        taxes_of(&receipt),
        expected.map(|(id, tax, sales)| (id, tax.to_owned(), sales.to_owned()))
    );
    Ok(())
}

#[test]
fn tax_is_added_when_prices_exclude_it() -> Result {
    let mut draft = invoice()?;
    draft.prices = LinePrices::TaxExclusive;
    // The spec's own tax-exclusive template prints 4320.00, which is not 15% of
    // 28200.00.
    draft.payments = vec![paid(MoneyType::Card, "34230.00")?];
    let receipt = check(draft)??;
    assert_eq!(receipt.total().to_string(), "34230.00");
    let vat = taxes_of(&receipt).pop();
    assert_eq!(vat, Some((VAT, "4230.00".into(), "32430.00".into())));
    Ok(())
}

#[test]
fn tax_is_rounded_once_for_each_tax_not_on_each_line() -> Result {
    let mut draft = invoice()?;
    // On its own, each line has 0.0039 of tax, which rounds to nothing.
    draft.lines = vec![line(VAT, "0.03", "1", "0.03")?; 100];
    draft.payments = vec![paid(MoneyType::Cash, "3.00")?];
    let receipt = check(draft)??;
    let expected = (VAT, "0.39".to_owned(), "3.00".to_owned());
    assert_eq!(taxes_of(&receipt), [expected]);
    Ok(())
}

#[test]
fn each_tax_code_has_its_own_tax_line() -> Result {
    let mut draft = invoice()?;
    draft.lines = Vec::new();
    for code in ["B", "A", "B"] {
        let mut new = line(VAT, "1.15", "1", "1.15")?;
        new.tax_code = Some(code.parse()?);
        draft.lines.push(new);
    }
    draft.payments = vec![paid(MoneyType::Cash, "3.45")?];
    let receipt = check(draft)??;
    let lines = receipt.taxes().lines().iter();
    let codes: Vec<_> = lines
        .map(|t| (t.tax_code.as_ref().map(TaxCode::as_str), t.tax_amount.get()))
        .collect();
    assert_eq!(codes, [(Some("A"), 15), (Some("B"), 30)]);
    Ok(())
}

#[test]
fn halves_round_away_from_zero() -> Result {
    for (price, quantity, total) in [
        ("0.125", "1", "0.13"),
        ("0.124999", "1", "0.12"),
        ("-0.125", "1", "-0.13"),
        ("1.005", "3", "3.02"),
        ("0.004", "1", "0.00"),
        ("0.000001", "0.000001", "0.00"),
    ] {
        let price: Price = price.parse()?;
        assert_eq!(price.times(quantity.parse()?), Some(total.parse()?));
    }
    Ok(())
}

#[test]
fn values_outside_their_limits_are_refused() {
    for bad in [
        "",
        "-",
        "1.1234567",
        "+1",
        "1e3",
        "--1",
        "9223372036854.775808",
    ] {
        assert!(bad.parse::<Price>().is_err(), "price {bad:?}");
    }
    for bad in ["0", "0.000000", "-1", "1.0000001"] {
        assert!(bad.parse::<Quantity>().is_err(), "quantity {bad:?}");
    }
    for bad in ["", "123", "123456", "123456789", "12 4", "ABCD"] {
        assert!(bad.parse::<HsCode>().is_err(), "HS code {bad:?}");
    }
    for bad in ["", "123456789", "12345678901", "123456789A"] {
        assert!(bad.parse::<BuyerTin>().is_err(), "TIN {bad:?}");
    }
    assert!("  ".parse::<BuyerName>().is_err());
    assert!("é".repeat(200).parse::<LineName>().is_ok());
    assert!("é".repeat(201).parse::<LineName>().is_err());
    assert!("1".repeat(51).parse::<InvoiceNo>().is_err());
}

// --- Invoices -----------------------------------------------------------

type Break = fn(&mut ReceiptDraft) -> Result;

#[test]
fn each_rule_refuses_an_invoice_that_breaks_it() -> Result {
    let cases: [(&str, Break, Problem); 13] = [
        ("RCPT018", |d| Ok(d.payments.clear()), Problem::NoPayments),
        (
            "RCPT047",
            |d| Ok(d.lines[0].hs_code = None),
            Problem::HsCodeMissing { line: 1 },
        ),
        (
            "RCPT022",
            |d| Ok(d.lines[4].kind = LineKind::Sale),
            Problem::LineSign { line: 5 },
        ),
        (
            "RCPT022",
            |d| Ok(d.lines[3].kind = LineKind::Discount),
            Problem::LineSign { line: 4 },
        ),
        (
            "RCPT024",
            |d| {
                d.lines[2].total = "599.99".parse()?;
                Ok(d.payments[0].amount = "4999.99".parse()?)
            },
            Problem::LineTotal {
                line: 3,
                total: Cents::new(59_999),
                expected: Cents::new(60_000),
            },
        ),
        (
            "RCPT025",
            |d| Ok(d.lines[1].tax_id = TaxId::new(9)?),
            Problem::UnknownTax {
                line: 2,
                tax_id: TaxId::new(9)?,
            },
        ),
        (
            "RCPT025",
            |d| Ok(d.lines[1].tax_id = TaxId::new(OLD_VAT)?),
            Problem::TaxNotValid {
                line: 2,
                tax_id: TaxId::new(OLD_VAT)?,
            },
        ),
        (
            "RCPT028",
            |d| {
                d.payments = vec![
                    paid(MoneyType::Cash, "-1.00")?,
                    paid(MoneyType::Card, "30001.00")?,
                ];
                Ok(())
            },
            Problem::PaymentSign { payment: 1 },
        ),
        (
            "RCPT039",
            |d| Ok(d.payments[1].amount = "25000.01".parse()?),
            Problem::PaymentsTotal {
                paid: Cents::new(3_000_001),
                total: Cents::new(3_000_000),
            },
        ),
        (
            "RCPT048",
            |d| Ok(d.lines[2].hs_code = Some("1234".parse()?)),
            Problem::HsCodeTooShort { line: 3 },
        ),
        (
            "RCPT048",
            |d| Ok(d.lines[3].hs_code = Some("1234".parse()?)),
            Problem::HsCodeTooShort { line: 4 },
        ),
        (
            "tax codes",
            |d| Ok(d.lines[0].tax_code = Some("A".parse()?)),
            Problem::MixedTaxCodes,
        ),
        (
            "own TIN",
            |d| {
                d.buyer = Some(Buyer {
                    name: "Us".parse()?,
                    tin: "1234567890".parse()?,
                });
                Ok(())
            },
            Problem::BuyerIsSeller,
        ),
    ];
    for (rule, break_it, expected) in cases {
        if rule.starts_with("RCPT") {
            assert_eq!(expected.rule(), Some(rule));
        }
        assert_eq!(problems(invoice()?, break_it)?, [expected], "{rule}");
    }
    Ok(())
}

#[test]
fn an_invoice_needs_lines_and_a_total_that_is_not_negative() -> Result {
    let found = problems(invoice()?, |d| Ok(d.lines.clear()))?;
    assert_eq!(found, [Problem::NoLines]);

    let found = problems(invoice()?, |d| {
        d.lines = vec![line(EXEMPT, "-5.00", "1", "-5.00")?];
        d.payments = vec![paid(MoneyType::Cash, "0.00")?];
        Ok(())
    })?;
    let total = Cents::new(-500);
    let paid = Cents::ZERO;
    assert_eq!(
        found,
        [
            Problem::TotalSign { total },
            Problem::PaymentsTotal { paid, total }
        ]
    );
    Ok(())
}

#[test]
fn a_price_that_rounds_to_nothing_still_needs_the_right_sign() -> Result {
    for (price, allowed) in [("0.001", true), ("0", false), ("-0.001", false)] {
        let mut draft = invoice()?;
        draft.lines = vec![line(EXEMPT, price, "1", "0.00")?];
        draft.lines[0].kind = LineKind::Sale;
        draft.payments = vec![paid(MoneyType::Cash, "0.00")?];
        let found = check(draft)?.err().map(|p| p.as_slice().to_vec());
        let expected = (!allowed).then(|| vec![Problem::LineSign { line: 1 }]);
        assert_eq!(found, expected, "{price}");
    }
    Ok(())
}

#[test]
fn every_problem_is_reported_at_once() -> Result {
    let found = problems(invoice()?, |d| {
        d.lines[0].hs_code = None;
        d.lines[1].tax_id = TaxId::new(9)?;
        d.payments.clear();
        Ok(())
    })?;
    let rules: Vec<_> = found.iter().filter_map(Problem::rule).collect();
    assert_eq!(rules, ["RCPT018", "RCPT047", "RCPT025"]);
    Ok(())
}

#[test]
fn a_line_without_a_price_is_only_checked_for_its_sign() -> Result {
    let mut draft = invoice()?;
    draft.lines = vec![line(VAT, "1.00", "3", "1.00")?];
    draft.payments = vec![paid(MoneyType::Cash, "1.00")?];
    draft.lines[0].price = None;
    assert!(check(draft.clone())?.is_ok());

    let found = problems(draft, |d| {
        d.lines.push(line(VAT, "1.00", "1", "1.00")?);
        d.lines[0].total = "-1.00".parse()?;
        Ok(d.payments[0].amount = Cents::ZERO)
    })?;
    assert_eq!(found, [Problem::LineSign { line: 1 }]);
    Ok(())
}

#[test]
fn only_a_vat_payer_charges_vat_or_needs_hs_codes() -> Result {
    let mut config = config()?;
    config.vat_payer = false;
    let date = "2023-07-03T18:48:00".parse()?;

    let found = invoice()?.check(date, &config, &day()?);
    let expected = [
        Problem::NotVatPayer { line: 1 },
        Problem::NotVatPayer { line: 2 },
    ];
    assert_eq!(
        found.err().map(|p| p.as_slice().to_vec()),
        Some(expected.into())
    );

    let mut draft = invoice()?;
    draft.lines.drain(..2);
    draft.payments = vec![paid(MoneyType::Cash, "1800.00")?];
    for line in &mut draft.lines {
        line.hs_code = None;
    }
    draft.check(date, &config, &day()?)?;

    // A note may repeat VAT that the original receipt charged.
    credit_note()?.check(date, &config, &day()?)?;
    Ok(())
}

#[test]
fn a_tax_with_two_rates_on_one_date_is_refused() -> Result {
    let mut config = config()?;
    let mut other = config.taxes[2];
    config.taxes.push(other);
    let date = "2023-07-03T18:48:00".parse()?;
    invoice()?.check(date, &config, &day()?)?;

    other.percent = Some(TaxPercent::from_hundredths(1550)?);
    config.taxes.push(other);
    let found = invoice()?.check(date, &config, &day()?);
    let tax_id = TaxId::new(VAT)?;
    assert_eq!(
        found.err().map(|p| p.as_slice().to_vec()),
        Some(vec![
            Problem::AmbiguousTax { line: 1, tax_id },
            Problem::AmbiguousTax { line: 2, tax_id }
        ])
    );
    Ok(())
}

#[test]
fn a_receipt_must_fall_inside_its_fiscal_day() -> Result {
    for (date, expected) in [
        ("2023-07-03T08:00:00", Some(Problem::BeforeDayOpened)),
        ("2023-07-03T08:00:01", None),
        ("2023-07-04T08:00:00", None),
        (
            "2023-07-04T08:00:01",
            Some(Problem::DayTooLong { max_hours: 24 }),
        ),
    ] {
        let found = invoice()?.check(date.parse()?, &config()?, &day()?);
        let found = found.err().map(|p| p.as_slice().to_vec());
        assert_eq!(found, expected.map(|problem| vec![problem]), "{date}");
    }
    Ok(())
}

#[test]
fn amounts_that_cannot_be_added_up_are_refused() -> Result {
    let found = problems(invoice()?, |d| {
        let mut huge = line(EXEMPT, "1.00", "1", "1.00")?;
        huge.price = None;
        huge.total = Cents::new(i64::MAX);
        d.lines = vec![huge; 2];
        Ok(())
    })?;
    assert_eq!(found, [Problem::TooLarge]);
    Ok(())
}

// --- Credit and debit notes ---------------------------------------------

fn original(draft: &mut ReceiptDraft) -> Result<&mut Adjustment> {
    match &mut draft.kind {
        ReceiptKind::CreditNote(adjustment) | ReceiptKind::DebitNote(adjustment) => Ok(adjustment),
        ReceiptKind::FiscalInvoice => Err("an invoice has no original".into()),
    }
}

#[test]
fn a_credit_note_gives_back_tax_and_is_numbered_as_one() -> Result {
    let receipt = check(credit_note()?)??;
    let expected = (VAT, "-15.00".to_owned(), "-115.00".to_owned());
    assert_eq!(taxes_of(&receipt), [expected]);

    let fields = receipt.number(
        DeviceId::new(321)?,
        ReceiptGlobalNo::FIRST,
        ChainLink::FirstOfDay,
    );
    assert_eq!(
        fields.signing_string(),
        "321CREDITNOTEZWL12023-07-03T18:48:00-1150015.00-1500-11500"
    );
    Ok(())
}

#[test]
fn each_rule_refuses_a_note_that_breaks_it() -> Result {
    let cases: [(&str, Break, Problem); 6] = [
        (
            "RCPT022",
            |d| Ok(d.lines[0].kind = LineKind::Discount),
            Problem::LineSign { line: 1 },
        ),
        (
            "RCPT033",
            |d| Ok(original(d)?.original.date = "2022-07-03T18:47:59".parse()?),
            Problem::OriginalTooOld,
        ),
        (
            "RCPT034",
            |d| Ok(original(d)?.notes = " ".to_owned()),
            Problem::NotesMissing,
        ),
        (
            "RCPT035",
            |d| Ok(original(d)?.original.remaining = "114.99".parse()?),
            Problem::CreditTooLarge {
                remaining: Cents::new(11_499),
            },
        ),
        (
            "RCPT036",
            |d| {
                let taxes = &mut original(d)?.original.taxes;
                Ok(taxes[0].1 = Some(TaxPercent::from_hundredths(1450)?))
            },
            Problem::TaxNotOnOriginal { line: 1 },
        ),
        (
            "RCPT042",
            |d| Ok(d.currency = "USD".parse()?),
            Problem::CurrencyDiffers {
                original: "ZWL".parse()?,
            },
        ),
    ];
    for (rule, break_it, expected) in cases {
        assert_eq!(expected.rule(), Some(rule));
        assert_eq!(problems(credit_note()?, break_it)?, [expected], "{rule}");
    }

    // Exactly 12 months is still allowed.
    let mut draft = credit_note()?;
    original(&mut draft)?.original.date = "2022-07-03T18:48:00".parse()?;
    assert!(check(draft)?.is_ok());
    Ok(())
}

#[test]
fn a_debit_note_is_positive_and_may_exceed_the_original() -> Result {
    let mut draft = invoice()?;
    draft.kind = ReceiptKind::DebitNote(adjustment()?);
    draft.lines = vec![line(VAT, "230.00", "1", "230.00")?];
    draft.payments = vec![paid(MoneyType::Credit, "230.00")?];
    assert!(check(draft.clone())?.is_ok());

    draft.payments = vec![paid(MoneyType::Credit, "-230.00")?];
    let found = problems(draft, |_| Ok(()))?;
    assert!(found.contains(&Problem::PaymentSign { payment: 1 }));
    Ok(())
}

// --- Properties ---------------------------------------------------------

proptest! {
    /// Any basket that passes adds up the way FDMS will add it, and a credit
    /// note for the same basket is its exact mirror.
    #[test]
    fn totals_agree_and_a_credit_note_mirrors_its_invoice(
        basket in prop::collection::vec((1_u64..5_000_000_000, 1_u64..50_000_000, 1_u32..=3), 1..20),
        exclusive: bool,
    ) {
        let build = |sign: &str| -> Result<ReceiptDraft> {
            let mut draft = invoice()?;
            draft.prices = if exclusive { LinePrices::TaxExclusive } else { LinePrices::TaxInclusive };
            draft.lines = Vec::new();
            for (price, quantity, tax) in &basket {
                let decimal = |v: u64| format!("{}.{:06}", v / 1_000_000, v % 1_000_000);
                let mut new = line(*tax, "1", "1", "1")?;
                let price: Price = format!("{sign}{}", decimal(*price)).parse()?;
                new.quantity = decimal(*quantity).parse()?;
                new.total = price.times(new.quantity).ok_or("too large")?;
                new.price = Some(price);
                draft.lines.push(new);
            }
            Ok(draft)
        };
        // The first try has the wrong payment, and says what the total is.
        let settle = |mut draft: ReceiptDraft| -> Result<CheckedReceipt> {
            draft.payments = vec![paid(MoneyType::Cash, "0.00")?];
            let total = match check(draft.clone())? {
                Ok(receipt) => return Ok(receipt),
                Err(problems) => match problems.as_slice() {
                    [Problem::PaymentsTotal { total, .. }] => *total,
                    _ => return Err(problems.into()),
                },
            };
            draft.payments[0].amount = total;
            Ok(check(draft)??)
        };
        let run = || -> Result<(CheckedReceipt, CheckedReceipt)> {
            let sale = settle(build("")?)?;
            let mut credit = build("-")?;
            let mut adjustment = adjustment()?;
            adjustment.original.remaining = sale.total();
            adjustment.original.taxes =
                sale.taxes().lines().iter().map(|t| (t.tax_id, t.tax_percent)).collect();
            credit.kind = ReceiptKind::CreditNote(adjustment);
            Ok((sale, settle(credit)?))
        };
        let (sale, credit) = run().map_err(|e| TestCaseError::fail(e.to_string()))?;

        let lines: i64 = sale.draft().lines.iter().map(|l| l.total.get()).sum();
        let tax: i64 = sale.taxes().lines().iter().map(|t| t.tax_amount.get()).sum();
        let sales: i64 = sale.taxes().lines().iter().map(|t| t.sales_amount_with_tax.get()).sum();
        prop_assert_eq!(sale.total().get(), lines + if exclusive { tax } else { 0 });
        prop_assert_eq!(sale.total().get(), sales);

        prop_assert_eq!(credit.total().get(), -sale.total().get());
        for (sold, returned) in sale.taxes().lines().iter().zip(credit.taxes().lines()) {
            prop_assert_eq!(sold.tax_amount.get(), -returned.tax_amount.get());
        }
    }
}
