//! A whole fiscal day against ZIMRA's test system (milestone 3 in DESIGN.md).

use std::error::Error;

use tela_fiscal_engine::core::{
    ApplicableTax, Cents, Currency, FiscalDayNo, LineKind, LinePrices, LocalDate, MoneyType,
    Payment, ReceiptGlobalNo, ReceiptLine, TaxPercent,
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

/// Opens a day, issues an invoice and a credit note in each currency, and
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
    // A taxpayer who isn't registered for VAT can't charge it (RCPT021).
    let usable = |tax: &&ApplicableTax| {
        let charges = tax
            .percent
            .is_some_and(|percent| percent != TaxPercent::ZERO);
        in_force(tax, today) && (config.fiscal.vat_payer || !charges)
    };
    let taxes: Vec<_> = config.fiscal.taxes.iter().filter(usable).take(2).collect();
    let Some(first) = taxes.first() else {
        return Err("ZIMRA lists no tax rate that this taxpayer can use today".into());
    };
    // With one rate, both lines use it.
    let second = taxes.get(1).unwrap_or(first);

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
        let sale = invoice(device, day, currency, first, second)?;
        let sold = issue(device, &sale, person)?;
        issue(
            device,
            &credit(device, day, currency, second, sold.global_no)?,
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

fn in_force(tax: &ApplicableTax, today: LocalDate) -> bool {
    tax.valid_from <= today && tax.valid_till.is_none_or(|till| today <= till)
}

fn invoice_no(device: &Device, day: FiscalDayNo, currency: Currency, kind: &str) -> String {
    // Unique for the taxpayer, who can have several devices.
    format!("TELA-{}-{day}-{}-{kind}", device.id(), currency.as_str())
}

/// Two lines, two rates where there are two, and two ways of paying.
fn invoice(
    device: &Device,
    day: FiscalDayNo,
    currency: Currency,
    first: &ApplicableTax,
    second: &ApplicableTax,
) -> Result<NewReceipt> {
    Ok(NewReceipt {
        kind: NewReceiptKind::FiscalInvoice,
        invoice_no: invoice_no(device, day, currency, "INV").parse()?,
        currency,
        prices: LinePrices::TaxInclusive,
        lines: vec![line(first, 1000)?, line(second, 555)?],
        payments: vec![paid(MoneyType::Cash, 1000), paid(MoneyType::Card, 555)],
        buyer: None,
    })
}

/// Takes back the second line.
fn credit(
    device: &Device,
    day: FiscalDayNo,
    currency: Currency,
    tax: &ApplicableTax,
    original: ReceiptGlobalNo,
) -> Result<NewReceipt> {
    Ok(NewReceipt {
        kind: NewReceiptKind::CreditNote(Change {
            original,
            notes: "Test of a return".to_owned(),
        }),
        invoice_no: invoice_no(device, day, currency, "CN").parse()?,
        currency,
        prices: LinePrices::TaxInclusive,
        lines: vec![line(tax, -555)?],
        payments: vec![paid(MoneyType::Card, -555)],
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
    person.tell(&format!(
        "Signed receipt {} for {} {}.\n  {}",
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
