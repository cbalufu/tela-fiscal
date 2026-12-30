//! A stand-in for ZIMRA's FDMS, for tests.
//!
//! It does what the spec and ZIMRA's Swagger file say, for one device, and it
//! can be told to misbehave. It checks what the engine is responsible for:
//! fields, numbering, dates, the chain, signatures and counters. It leaves out
//! the rules that `core` checks and tests itself.
//!
//! Passing here says that Tela agrees with our reading of the spec. It doesn't
//! show that FDMS agrees.

pub mod https;

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};

use p256::ecdsa::signature::hazmat::PrehashVerifier;
use p256::ecdsa::{Signature, VerifyingKey};
use p256::pkcs8::DecodePublicKey;
use serde::Deserialize;
use serde_json::json;
use serde_json::value::RawValue;
use tela_fiscal_core::{
    ChainLink, CounterKey, DayCounters, DeviceId, DeviceSignature, FiscalDay, FiscalDayNo,
    FiscalHash, LocalDateTime, Payment, ReceiptFields, ReceiptGlobalNo, ReceiptTax, ReceiptTaxes,
    TaxId,
};

/// Something to go wrong with one call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// The request never arrives.
    Lost,
    /// The request is carried out, but the answer never arrives.
    AnswerLost,
    /// The server fails without doing anything.
    ServerError,
    /// The server refuses with this status and error code.
    Refused(u16, &'static str),
    /// The request is carried out, but the answer is a web page.
    Garbled,
}

/// The state of the fiscal day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Day {
    Closed,
    Opened,
    CloseInitiated,
    CloseFailed,
}

/// A receipt that was stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    /// Its number.
    pub global_no: u32,
    /// Its fiscal day.
    pub day_no: u32,
    /// Its hash, as sent.
    pub hash: String,
    /// The rules it broke, with their colours.
    pub problems: Vec<(&'static str, &'static str)>,
}

struct State {
    day: Day,
    day_no: u32,
    opened: Option<LocalDateTime>,
    receipts: Vec<Stored>,
    last_date: Option<LocalDateTime>,
    last_hash: Option<FiscalHash>,
    last_counter: u32,
    counters: DayCounters,
    closing_error: Option<&'static str>,
    /// How the close being worked on will turn out.
    outcome: Option<&'static str>,
    faults: VecDeque<Option<Fault>>,
    fail_next_close: Option<&'static str>,
    calls: Vec<String>,
    codes_in_text: bool,
    last_before: u32,
    /// Whether `GetStatus` says so while there are no receipts here.
    last_before_known: bool,
}

/// The server, for one device.
pub struct FakeFdms {
    device: DeviceId,
    public_key_der: Option<Vec<u8>>,
    state: Mutex<State>,
}

/// Refuses with a status and FDMS's error code.
type Answer = Result<String, (u16, &'static str)>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OpenDay {
    fiscal_day_no: u32,
    fiscal_day_opened: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SubmitReceipt {
    receipt: Receipt,
}

// The fields that Swagger lists. Unused ones are there so that no other is let
// through.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[allow(dead_code)]
struct Receipt {
    receipt_type: String,
    receipt_currency: String,
    receipt_counter: u32,
    receipt_global_no: u32,
    invoice_no: String,
    buyer_data: Option<serde_json::Value>,
    receipt_notes: Option<String>,
    receipt_date: String,
    credit_debit_note: Option<CreditDebitNote>,
    receipt_lines_tax_inclusive: bool,
    receipt_lines: Vec<Line>,
    receipt_taxes: Vec<Tax>,
    receipt_payments: Vec<Paid>,
    receipt_total: Box<RawValue>,
    receipt_device_signature: SignatureData,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreditDebitNote {
    #[serde(rename = "deviceID")]
    device_id: u32,
    receipt_global_no: u32,
    fiscal_day_no: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[allow(dead_code)]
struct Line {
    receipt_line_type: String,
    receipt_line_no: u32,
    #[serde(rename = "receiptLineHSCode")]
    hs_code: Option<String>,
    receipt_line_name: String,
    receipt_line_price: Option<Box<RawValue>>,
    receipt_line_quantity: Box<RawValue>,
    receipt_line_total: Box<RawValue>,
    tax_code: Option<String>,
    tax_percent: Option<Box<RawValue>>,
    #[serde(rename = "taxID")]
    tax_id: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Tax {
    tax_code: Option<String>,
    tax_percent: Option<Box<RawValue>>,
    #[serde(rename = "taxID")]
    tax_id: u32,
    tax_amount: Box<RawValue>,
    sales_amount_with_tax: Box<RawValue>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Paid {
    money_type_code: String,
    payment_amount: Box<RawValue>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SignatureData {
    hash: String,
    signature: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CloseDay {
    fiscal_day_no: u32,
    fiscal_day_counters: Vec<Counter>,
    fiscal_day_device_signature: SignatureData,
    receipt_counter: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Counter {
    fiscal_counter_type: String,
    fiscal_counter_currency: String,
    #[serde(rename = "fiscalCounterTaxID")]
    tax_id: Option<u32>,
    fiscal_counter_tax_percent: Option<Box<RawValue>>,
    fiscal_counter_money_type: Option<String>,
    fiscal_counter_value: Box<RawValue>,
}

impl FakeFdms {
    /// A device that has never opened a day. Give the public key as DER to have
    /// signatures checked.
    pub fn new(device: DeviceId, public_key_der: Option<Vec<u8>>) -> Self {
        Self {
            device,
            public_key_der,
            state: Mutex::new(State {
                day: Day::Closed,
                day_no: 0,
                opened: None,
                receipts: Vec::new(),
                last_date: None,
                last_hash: None,
                last_counter: 0,
                counters: DayCounters::new(),
                closing_error: None,
                outcome: None,
                faults: VecDeque::new(),
                fail_next_close: None,
                calls: Vec::new(),
                codes_in_text: false,
                last_before: 0,
                last_before_known: false,
            }),
        }
    }

    /// Lets this many calls through, then makes one go wrong.
    pub fn fail_after(&self, calls: usize, fault: Fault) {
        let mut state = self.state();
        state.faults.extend(core::iter::repeat_n(None, calls));
        state.faults.push_back(Some(fault));
    }

    /// Makes the next close fail with one of the codes of §5.4.9.
    pub fn fail_next_close(&self, code: &'static str) {
        self.state().fail_next_close = Some(code);
    }

    /// The device issued this many receipts before. `GetStatus` doesn't say so,
    /// as can happen after a day was closed by hand.
    pub fn used_before(&self, receipts: u32) {
        self.state().last_before = receipts;
    }

    /// The device closed this day before, and issued this many receipts.
    /// `GetStatus` says so.
    pub fn closed_before(&self, day_no: u32, receipts: u32) {
        let mut state = self.state();
        state.day_no = day_no;
        state.last_before = receipts;
        state.last_before_known = true;
    }

    /// Writes error codes inside a sentence from now on, with no `errorCode`.
    /// The maintainer's earlier client has seen FDMS do so.
    pub fn put_codes_in_text(&self) {
        self.state().codes_in_text = true;
    }

    /// Closes the day as a person can in ZIMRA's portal.
    pub fn close_by_hand(&self) {
        self.state().day = Day::Closed;
    }

    /// Every receipt that was stored, in order of arrival.
    pub fn receipts(&self) -> Vec<Stored> {
        self.state().receipts.clone()
    }

    /// The operations called so far, including those that went wrong.
    pub fn calls(&self) -> Vec<String> {
        self.state().calls.clone()
    }

    /// Handles a request. `None` means that no answer arrives.
    pub fn handle(&self, path: &str, body: Option<&str>) -> Option<(u16, String)> {
        let mut state = self.state();
        let prefix = format!("/Device/v1/{}/", self.device);
        let operation = path.strip_prefix(&prefix).unwrap_or_default();
        state.calls.push(operation.to_owned());
        let fault = state.faults.pop_front().flatten();
        let in_text = state.codes_in_text;
        let problem = |status, code: &str| {
            if in_text && !code.is_empty() {
                let detail = format!("The request was refused ({code}).");
                json!({"title": "Refused", "status": status, "detail": detail}).to_string()
            } else {
                problem(status, code)
            }
        };
        match fault {
            Some(Fault::Lost) => return None,
            Some(Fault::ServerError) => return Some((500, problem(500, ""))),
            Some(Fault::Refused(status, code)) => return Some((status, problem(status, code))),
            Some(Fault::AnswerLost | Fault::Garbled) | None => {}
        }
        let answer = match (operation, body) {
            ("GetStatus", None) => Ok(state.status()),
            ("OpenDay", Some(body)) => state.open_day(body),
            ("SubmitReceipt", Some(body)) => self.submit(&mut state, body),
            ("CloseDay", Some(body)) => self.close_day(&mut state, body),
            _ => Err((404, "")),
        };
        match fault {
            Some(Fault::AnswerLost) => None,
            Some(Fault::Garbled) => Some((200, "<html>Gateway</html>".to_owned())),
            _ => Some(match answer {
                Ok(body) => (200, body),
                Err((status, code)) => (status, problem(status, code)),
            }),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn submit(&self, state: &mut State, body: &str) -> Answer {
        const MALFORMED: (u16, &str) = (400, "");
        let SubmitReceipt { receipt } = serde_json::from_str(body).map_err(|_| MALFORMED)?;
        let same = |stored: &Stored| {
            stored.global_no == receipt.receipt_global_no
                && stored.hash == receipt.receipt_device_signature.hash
        };
        // §4.7: the same receipt again gets the first answer.
        if let Some(position) = state.receipts.iter().position(same) {
            return Ok(accepted(position, &[]));
        }
        if !matches!(state.day, Day::Opened | Day::CloseFailed) {
            return Err((422, "RCPT01"));
        }
        let (fields, payments) = self
            .read(&receipt, state.link(receipt.receipt_counter))
            .ok_or(MALFORMED)?;

        let mut problems = Vec::new();
        let last_no = state.receipts.last();
        let last_no = last_no.map_or(state.last_before, |last| last.global_no);
        if Some(receipt.receipt_counter) != state.last_counter.checked_add(1) {
            problems.push(("RCPT011", "Red"));
        }
        if Some(receipt.receipt_global_no) != last_no.checked_add(1) {
            problems.push(("RCPT012", "Red"));
        }
        if state.opened.is_some_and(|opened| fields.date <= opened) {
            problems.push(("RCPT014", "Yellow"));
        }
        if !self.signed(&receipt.receipt_device_signature, &fields.hash()) {
            problems.push(("RCPT020", "Red"));
        }
        if state.last_date.is_some_and(|last| fields.date <= last) {
            problems.push(("RCPT030", "Red"));
        }
        if let Some(note) = &receipt.credit_debit_note {
            let known = state.receipts.iter().any(|stored| {
                stored.global_no == note.receipt_global_no && stored.day_no == note.fiscal_day_no
            });
            if !known || note.device_id != self.device.get() {
                problems.push(("RCPT032", "Red"));
            }
        }
        state
            .counters
            .add_receipt(
                fields.receipt_type,
                fields.currency,
                &fields.taxes,
                &payments,
            )
            .map_err(|_| MALFORMED)?;
        state.last_date = Some(fields.date);
        state.last_hash = Some(fields.hash());
        state.last_counter = receipt.receipt_counter;
        let answer = accepted(state.receipts.len(), &problems);
        state.receipts.push(Stored {
            global_no: receipt.receipt_global_no,
            day_no: state.day_no,
            hash: receipt.receipt_device_signature.hash,
            problems,
        });
        Ok(answer)
    }

    fn read(
        &self,
        receipt: &Receipt,
        previous: ChainLink,
    ) -> Option<(ReceiptFields, Vec<Payment>)> {
        let taxes = receipt
            .receipt_taxes
            .iter()
            .map(|tax| {
                Some(ReceiptTax {
                    tax_id: TaxId::new(tax.tax_id).ok()?,
                    tax_code: tax.tax_code.as_deref().map(str::parse).transpose().ok()?,
                    tax_percent: tax
                        .tax_percent
                        .as_ref()
                        .map(|percent| percent.get().parse())
                        .transpose()
                        .ok()?,
                    tax_amount: tax.tax_amount.get().parse().ok()?,
                    sales_amount_with_tax: tax.sales_amount_with_tax.get().parse().ok()?,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let payments = receipt
            .receipt_payments
            .iter()
            .map(|paid| {
                Some(Payment {
                    money_type: paid.money_type_code.parse().ok()?,
                    amount: paid.payment_amount.get().parse().ok()?,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let fields = ReceiptFields {
            device_id: self.device,
            receipt_type: receipt.receipt_type.parse().ok()?,
            currency: receipt.receipt_currency.parse().ok()?,
            global_no: ReceiptGlobalNo::new(receipt.receipt_global_no).ok()?,
            date: receipt.receipt_date.parse().ok()?,
            total: receipt.receipt_total.get().parse().ok()?,
            taxes: ReceiptTaxes::new(taxes).ok()?,
            previous,
        };
        Some((fields, payments))
    }

    /// Whether the hash is the right one and the signature is for it.
    fn signed(&self, sent: &SignatureData, hash: &FiscalHash) -> bool {
        let verify = |der: &Vec<u8>| {
            let key = VerifyingKey::from_public_key_der(der).ok()?;
            let bytes: DeviceSignature = sent.signature.parse().ok()?;
            let signature = Signature::from_der(bytes.as_bytes()).ok()?;
            key.verify_prehash(hash.as_bytes(), &signature).ok()
        };
        sent.hash == hash.to_string()
            && self
                .public_key_der
                .as_ref()
                .is_none_or(|der| verify(der).is_some())
    }

    fn close_day(&self, state: &mut State, body: &str) -> Answer {
        let request: CloseDay = serde_json::from_str(body).map_err(|_| (400, ""))?;
        match state.day {
            Day::Opened | Day::CloseFailed => {}
            Day::CloseInitiated => return Err((422, "FISC03")),
            Day::Closed => return Err((422, "FISC04")),
        }
        // §4.11 says that this is an error, but not which.
        let blocked = state.receipts.iter().any(|receipt| {
            receipt.day_no == state.day_no
                && receipt.problems.iter().any(|(_, color)| *color != "Yellow")
        });
        if blocked || request.fiscal_day_no != state.day_no {
            return Err((422, ""));
        }
        let hash = FiscalDayNo::new(state.day_no)
            .ok()
            .zip(state.opened)
            .map(|(day_no, opened)| {
                FiscalDay {
                    device_id: self.device,
                    day_no,
                    opened_on: opened.date(),
                    counters: state.counters.clone(),
                }
                .hash()
            });
        state.outcome = state.fail_next_close.take().or_else(|| {
            if counters(&request) != Some(expected(&state.counters))
                || request.receipt_counter != state.last_counter
            {
                Some("CountersMismatch")
            } else if !hash
                .is_some_and(|hash| self.signed(&request.fiscal_day_device_signature, &hash))
            {
                Some("BadCertificateSignature")
            } else {
                None
            }
        });
        state.day = Day::CloseInitiated;
        Ok(json!({"operationID": "FAKE"}).to_string())
    }
}

impl State {
    fn link(&self, counter: u32) -> ChainLink {
        match self.last_hash {
            Some(hash) if counter > 1 => ChainLink::After(hash),
            _ => ChainLink::FirstOfDay,
        }
    }

    fn open_day(&mut self, body: &str) -> Answer {
        let request: OpenDay = serde_json::from_str(body).map_err(|_| (400, ""))?;
        let opened = request.fiscal_day_opened.parse().map_err(|_| (400, ""))?;
        // Asking twice is refused, even for the same day.
        if self.day != Day::Closed || Some(request.fiscal_day_no) != self.day_no.checked_add(1) {
            return Err((422, "FISC01"));
        }
        self.day = Day::Opened;
        self.day_no = request.fiscal_day_no;
        self.opened = Some(opened);
        self.last_counter = 0;
        self.last_hash = None;
        self.counters = DayCounters::new();
        Ok(json!({"operationID": "FAKE", "fiscalDayNo": self.day_no}).to_string())
    }

    /// Reports the state. A close that was being worked on is finished by the
    /// time of the next call.
    fn status(&mut self) -> String {
        let name = match self.day {
            Day::Closed => "FiscalDayClosed",
            Day::Opened => "FiscalDayOpened",
            Day::CloseInitiated => "FiscalDayCloseInitiated",
            Day::CloseFailed => "FiscalDayCloseFailed",
        };
        let mut answer = json!({"operationID": "FAKE", "fiscalDayStatus": name});
        if let Some(answer) = answer.as_object_mut() {
            if self.day_no > 0 {
                answer.insert("lastFiscalDayNo".to_owned(), json!(self.day_no));
            }
            if let Some(last) = self.receipts.last() {
                answer.insert("lastReceiptGlobalNo".to_owned(), json!(last.global_no));
            } else if self.last_before_known {
                answer.insert("lastReceiptGlobalNo".to_owned(), json!(self.last_before));
            }
            if let (Day::CloseFailed, Some(code)) = (self.day, self.closing_error) {
                answer.insert("fiscalDayClosingErrorCode".to_owned(), json!(code));
            }
        }
        if self.day == Day::CloseInitiated {
            self.closing_error = self.outcome.take();
            self.day = match self.closing_error {
                Some(_) => Day::CloseFailed,
                None => Day::Closed,
            };
        }
        answer.to_string()
    }
}

/// A counter in a form that can be compared: type, currency, tax ID, rate,
/// money type and value.
type Compared = (
    String,
    String,
    Option<u32>,
    Option<String>,
    Option<String>,
    String,
);

fn counters(request: &CloseDay) -> Option<Vec<Compared>> {
    request
        .fiscal_day_counters
        .iter()
        .map(|counter| {
            Some((
                counter.fiscal_counter_type.clone(),
                counter.fiscal_counter_currency.clone(),
                counter.tax_id,
                counter
                    .fiscal_counter_tax_percent
                    .as_ref()
                    .map(|percent| percent.get().to_owned()),
                counter.fiscal_counter_money_type.clone(),
                counter.fiscal_counter_value.get().to_owned(),
            ))
        })
        .collect()
}

fn expected(counters: &DayCounters) -> Vec<Compared> {
    counters
        .non_zero()
        .map(|(key, value)| match key {
            CounterKey::ByTax {
                counter,
                currency,
                tax_id,
                tax_percent,
            } => (
                counter.fdms_name().to_owned(),
                currency.to_string(),
                Some(tax_id.get()),
                tax_percent.map(|percent| percent.to_string()),
                None,
                value.to_string(),
            ),
            CounterKey::Balance {
                currency,
                money_type,
            } => (
                "BalanceByMoneyType".to_owned(),
                currency.to_string(),
                None,
                None,
                Some(money_type.fdms_name().to_owned()),
                value.to_string(),
            ),
        })
        .collect()
}

fn accepted(position: usize, problems: &[(&str, &str)]) -> String {
    let errors: Vec<_> = problems
        .iter()
        .map(|(code, color)| json!({"validationErrorCode": code, "validationErrorColor": color}))
        .collect();
    json!({
        "operationID": "FAKE",
        "receiptID": position.saturating_add(1000),
        "serverDate": "2026-12-30T12:00:00",
        "receiptServerSignature": {
            "certificateThumbprint": "00",
            "hash": "",
            "signature": "",
        },
        "validationErrors": errors,
    })
    .to_string()
}

fn problem(status: u16, code: &str) -> String {
    let mut problem = json!({"title": "Refused", "status": status});
    if let (false, Some(problem)) = (code.is_empty(), problem.as_object_mut()) {
        problem.insert("errorCode".to_owned(), json!(code));
    }
    problem.to_string()
}
