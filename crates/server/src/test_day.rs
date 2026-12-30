//! A whole fiscal day against ZIMRA's test system (milestone 3 in DESIGN.md).

use std::error::Error;

use tela_fiscal_engine::core::{
    ApplicableTax, Cents, Currency, FiscalConfig, FiscalDayNo, InvoiceNo, LineKind, LinePrices,
    LocalDate, MoneyType, Payment, ReceiptGlobalNo, ReceiptLine, TaxPercent, tax_on,
};
use tela_fiscal_engine::{
    Acknowledgement, Change, Clock, Closing, Connection, Device, EngineError, NewReceipt,
    NewReceiptKind, ReceiptState, SavedReceipt, Sent, SystemClock,
};

use crate::commands::explained;
use crate::terminal::Person;

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

/// How often to ask again after no answer, and whether a day has closed.
const TRIES: u32 = 40;
const SECONDS_BETWEEN: u64 = 3;

/// Opens a day, issues two invoices and a credit note in each currency, and
/// closes it. Running it again after a failure carries on with the same day:
/// the receipts have fixed keys, so none is issued twice.
pub(crate) fn run(
    device: &Device,
    connection: &Connection,
    currencies: &[Currency],
    person: &mut dyn Person,
) -> Result {
    let config = device.refresh_config(connection).map_err(explained)?;
    let today = SystemClock.now().ok_or(EngineError::NoClock)?.date();
    let [charged, other] = choose(&config.fiscal, today)
        .ok_or("ZIMRA lists no tax rate that this taxpayer can use today")?;
    person.tell(&format!("Using {} and {}.", named(&charged), named(&other)));

    device.check_clock(connection);
    match device.open_day() {
        Ok(day) => person.tell(&format!("Opened day {}.", day.day_no)),
        Err(EngineError::DayAlreadyOpen) => person.tell("Carrying on with the open day."),
        Err(error) => return Err(error.into()),
    }
    send_all(device, connection, person)?;
    let status = device.fdms_status(connection).map_err(explained)?;
    let day = status.last_day_no.ok_or("ZIMRA doesn't name the day")?;

    for &currency in currencies {
        let no = |kind| invoice_no(device, day, currency, kind).parse();
        let sale = invoice(no("INV")?, currency, &charged, &other)?;
        let sold = issue(device, &sale, person)?;
        let back = credit(no("CN")?, currency, &charged, sold.global_no)?;
        issue(device, &back, person)?;
        issue(
            device,
            &without_tax(no("NET")?, currency, &charged)?,
            person,
        )?;
    }
    let clean = send_all(device, connection, person)?;
    if !clean {
        return Err(
            "ZIMRA found a problem that keeps the day from closing. It has to be closed by hand in \
             ZIMRA's portal. Keep Tela's folder: it has ZIMRA's full answers"
                .into(),
        );
    }
    let day = close(device, connection, person)?;
    person.tell(&format!(
        "ZIMRA closed day {day}. The whole test day worked."
    ));
    Ok(())
}

/// The highest rate, and another tax that charges nothing if there is one. A day
/// without any tax to pay would prove little. With one tax, both are the same.
fn choose(config: &FiscalConfig, today: LocalDate) -> Option<[ApplicableTax; 2]> {
    let rate = |tax: &ApplicableTax| tax.percent.unwrap_or(TaxPercent::ZERO);
    // A taxpayer who isn't registered for VAT can't charge it (RCPT021).
    let usable = |tax: &&ApplicableTax| {
        in_force(tax, today) && (config.vat_payer || rate(tax) == TaxPercent::ZERO)
    };
    let usable = || config.taxes.iter().filter(usable);
    let charged = *usable().max_by_key(|tax| rate(tax))?;
    let other = usable().filter(|tax| tax.id != charged.id);
    let other = other.min_by_key(|tax| rate(tax));
    Some([charged, other.copied().unwrap_or(charged)])
}

fn in_force(tax: &ApplicableTax, today: LocalDate) -> bool {
    tax.valid_from <= today && tax.valid_till.is_none_or(|till| today <= till)
}

fn named(tax: &ApplicableTax) -> String {
    match tax.percent {
        Some(percent) => format!("tax {} ({percent}%)", tax.id),
        None => format!("tax {} (exempt)", tax.id),
    }
}

fn invoice_no(device: &Device, day: FiscalDayNo, currency: Currency, kind: &str) -> String {
    // Unique for the taxpayer, who can have several devices.
    format!("TELA-{}-{day}-{}-{kind}", device.id(), currency.as_str())
}

/// Two taxes and two ways of paying. At 15.5%, tax on the sum of the first two
/// lines is 1.04, but 1.05 if each line is rounded by itself.
fn invoice(
    invoice_no: InvoiceNo,
    currency: Currency,
    charged: &ApplicableTax,
    other: &ApplicableTax,
) -> Result<NewReceipt> {
    Ok(NewReceipt {
        kind: NewReceiptKind::FiscalInvoice,
        invoice_no,
        currency,
        prices: LinePrices::TaxInclusive,
        lines: vec![line(charged, 333)?, line(charged, 444)?, line(other, 555)?],
        payments: vec![paid(MoneyType::Cash, 1000), paid(MoneyType::Card, 332)],
        buyer: None,
    })
}

/// Takes back the second line. Cash and card both keep something, so that both
/// are in the day's totals.
fn credit(
    invoice_no: InvoiceNo,
    currency: Currency,
    tax: &ApplicableTax,
    original: ReceiptGlobalNo,
) -> Result<NewReceipt> {
    Ok(NewReceipt {
        kind: NewReceiptKind::CreditNote(Change {
            original,
            notes: "Test of a return".to_owned(),
        }),
        invoice_no,
        currency,
        prices: LinePrices::TaxInclusive,
        lines: vec![line(tax, -444)?],
        payments: vec![paid(MoneyType::Cash, -444)],
        buyer: None,
    })
}

/// A price without tax. At 15.5%, the tax is 46.5 cents, which has to round up.
fn without_tax(
    invoice_no: InvoiceNo,
    currency: Currency,
    tax: &ApplicableTax,
) -> Result<NewReceipt> {
    const PRICE: i64 = 300;
    let added = tax_on(Cents::new(PRICE), tax.percent.unwrap_or(TaxPercent::ZERO));
    let total = added.and_then(|added| added.checked_add(Cents::new(PRICE)));
    Ok(NewReceipt {
        kind: NewReceiptKind::FiscalInvoice,
        invoice_no,
        currency,
        prices: LinePrices::TaxExclusive,
        lines: vec![line(tax, PRICE)?],
        payments: vec![Payment {
            money_type: MoneyType::Card,
            amount: total.ok_or("the tax is too large")?,
        }],
        buyer: None,
    })
}

fn line(tax: &ApplicableTax, cents: i64) -> Result<ReceiptLine> {
    let total = Cents::new(cents);
    Ok(ReceiptLine {
        kind: LineKind::Sale,
        name: "Biscuits".parse()?,
        // Sweet biscuits.
        hs_code: Some("19053100".parse()?),
        price: Some(total.to_string().parse()?),
        quantity: "1".parse()?,
        total,
        tax_id: tax.id,
        tax_code: None,
    })
}

const fn paid(money_type: MoneyType, cents: i64) -> Payment {
    Payment {
        money_type,
        amount: Cents::new(cents),
    }
}

fn issue(device: &Device, receipt: &NewReceipt, person: &mut dyn Person) -> Result<SavedReceipt> {
    let saved = device.submit(&receipt.invoice_no.as_str().parse()?, receipt)?;
    let taxes = saved.taxes.lines().iter().map(|tax| tax.tax_amount);
    let tax = Cents::checked_sum(taxes).ok_or("the tax is too large")?;
    person.tell(&format!(
        "Signed receipt {} for {} {}, with {tax} tax.\n  {}",
        saved.global_no,
        saved.currency.as_str(),
        saved.total,
        saved.qr_url
    ));
    Ok(saved)
}

/// Sends everything that is waiting. `false` if ZIMRA marked a receipt in a way
/// that keeps the day from closing.
pub(crate) fn send_all(
    device: &Device,
    connection: &Connection,
    person: &mut dyn Person,
) -> Result<bool> {
    let mut clean = true;
    let mut failures = 0;
    loop {
        match device.send_next(connection) {
            Ok(Sent::Nothing) => return Ok(clean),
            Ok(Sent::DayOpened(day)) => person.tell(&format!("ZIMRA has opened day {day}.")),
            Ok(Sent::Receipt(receipt)) => clean &= report(&receipt, person),
            Err(EngineError::NoAnswer(why)) if failures < 3 => {
                failures = u32::saturating_add(failures, 1);
                person.tell(&format!("No answer ({why}). Sending the same bytes again."));
                person.wait(SECONDS_BETWEEN);
            }
            Err(error) => return Err(explained(error)),
        }
    }
}

fn report(receipt: &SavedReceipt, person: &mut dyn Person) -> bool {
    let no = receipt.global_no;
    if receipt.state == ReceiptState::Accepted {
        person.tell(&format!("ZIMRA accepted receipt {no}."));
        return true;
    }
    for problem in receipt.fdms.iter().flat_map(|answer| &answer.problems) {
        person.tell(&format!(
            "ZIMRA has receipt {no}, but marked it {}: {}.",
            problem.color, problem.rule
        ));
    }
    !receipt
        .fdms
        .as_ref()
        .is_some_and(Acknowledgement::stops_the_close)
}

/// Closes the day, and waits until ZIMRA has decided.
pub(crate) fn close(
    device: &Device,
    connection: &Connection,
    person: &mut dyn Person,
) -> Result<FiscalDayNo> {
    person.tell("Closing the day.");
    for _ in 0..TRIES {
        match device.close_day(connection) {
            Ok(Closing::Closed(day)) => return Ok(day),
            Ok(Closing::Failed { code }) => {
                return Err(format!("ZIMRA refused to close the day: {code}").into());
            }
            Ok(Closing::InProgress) | Err(EngineError::NoAnswer(_)) => {
                person.wait(SECONDS_BETWEEN);
            }
            Err(error) => return Err(explained(error)),
        }
    }
    Err("ZIMRA is still closing the day; run this again in a while".into())
}
