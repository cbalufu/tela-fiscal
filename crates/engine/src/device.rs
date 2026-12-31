//! Opening days and issuing receipts for one device.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tela_fiscal_core::{
    Cents, ChainLink, CounterKey, DayCounters, DeviceId, FiscalDayNo, LocalDateTime, OpenDay,
    Original, ReceiptCounter, ReceiptGlobalNo, ReceiptType, Signer, VerificationCode, receipt_date,
    receipt_qr_url, sign,
};

use crate::config::DeviceConfig;
use crate::connection::Connection;
use crate::engine::Shared;
use crate::error::EngineError;
use crate::fdms::{self, Fdms, FdmsRequest, FdmsStatus};
use crate::receipt::{IdempotencyKey, NewReceipt, OpenedDay, ReceiptState, SavedReceipt};
use crate::storage::{DayRow, DayState, LockNo, ReceiptRow, StorageError, Transaction};
use crate::wire::{self, OriginalNumbers, ReadReceipt};

/// A fiscal device that this engine has taken over.
pub struct Device {
    pub(crate) shared: Arc<Shared>,
    pub(crate) id: DeviceId,
    lock: LockNo,
    pub(crate) signer: Arc<dyn Signer>,
    /// Held while talking to FDMS, so that messages go one at a time. True once
    /// FDMS's numbers have been compared with this database's.
    pub(crate) talking: Mutex<bool>,
    /// How many seconds ahead the clock is, if that is too far to sign.
    clock_ahead: Mutex<Option<i64>>,
}

/// How many seconds the clock may be ahead of FDMS's. Tela's own choice: what
/// FDMS allows isn't known (question 19 in DESIGN.md).
const MOST_AHEAD: i64 = 300;

/// Where a device stands according to this database alone, so it also works
/// without a connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Standing {
    /// The latest fiscal day, if Tela has opened one.
    pub day: Option<StandingDay>,
    /// The last receipt issued, here or before Tela took the device over.
    pub last_global_no: Option<ReceiptGlobalNo>,
    /// How many messages are waiting to be sent to FDMS.
    pub waiting: u32,
    /// The receipt that FDMS refused, which holds up the rest.
    pub refused: Option<ReceiptGlobalNo>,
    /// Why nothing may be signed, if FDMS has records that are missing here.
    pub blocked: Option<String>,
}

/// The config that receipts are checked against now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigInUse {
    /// The unclosed day that it was fixed for. `None` if there is no such day:
    /// it is then the last one saved, and the next day may get a newer one.
    pub day_no: Option<FiscalDayNo>,
    /// What it says.
    pub config: DeviceConfig,
}

/// The latest fiscal day.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StandingDay {
    /// Its number.
    pub day_no: FiscalDayNo,
    /// When it was opened.
    pub opened_at: LocalDateTime,
    /// How far it has got.
    pub state: DayState,
    /// The most hours it may stay open. After that it takes no receipts.
    pub max_hours: u32,
    /// How many hours before that to warn people, as ZIMRA set it.
    pub warn_hours: u32,
    /// Its receipts that FDMS marked in a way that keeps it from closing. None
    /// once it is closed.
    pub faulty: Vec<ReceiptGlobalNo>,
}

impl StandingDay {
    /// The seconds until it can't take receipts any more. Negative after that.
    pub fn seconds_left(&self, now: LocalDateTime) -> i64 {
        let open = now.seconds_since(self.opened_at);
        seconds(self.max_hours).saturating_sub(open)
    }

    /// Whether people have to be told to close it now (§9). Tela never closes
    /// it by itself.
    pub fn closes_soon(&self, now: LocalDateTime) -> bool {
        self.state != DayState::Closed && self.seconds_left(now) <= seconds(self.warn_hours)
    }
}

fn seconds(hours: u32) -> i64 {
    i64::from(hours).saturating_mul(3600)
}

impl Device {
    pub(crate) fn take(
        shared: Arc<Shared>,
        id: DeviceId,
        signer: Arc<dyn Signer>,
    ) -> Result<Self, EngineError> {
        let lock = shared.transact(|tx| {
            let lock = tx.take_lock(id)?.ok_or(EngineError::UnknownDevice(id))?;
            if let Some(day) = tx.latest_day(id)?
                && day.state != DayState::Closed
            {
                check_day(tx, id, day.day_no)?;
            }
            Ok(lock)
        })?;
        Ok(Self {
            shared,
            id,
            lock,
            signer,
            talking: Mutex::new(false),
            clock_ahead: Mutex::new(None),
        })
    }

    /// The device's number.
    pub const fn id(&self) -> DeviceId {
        self.id
    }

    /// What signs for the device.
    pub fn signer(&self) -> Arc<dyn Signer> {
        Arc::clone(&self.signer)
    }

    /// Saves a getConfig response, exactly as FDMS sent it. The next fiscal day
    /// uses it.
    pub fn save_config(&self, response: &str) -> Result<DeviceConfig, EngineError> {
        let config = DeviceConfig::from_response(response)?;
        self.transact(|tx| {
            // Any change is kept, also in parts that Tela doesn't use (§9).
            let latest = tx.latest_config(self.id)?;
            if latest.is_none_or(|latest| content(&latest.response) != content(response)) {
                tx.add_config(self.id, response)?;
            }
            Ok(())
        })?;
        Ok(config)
    }

    /// Asks FDMS for the device's config and saves it. Do this before each new
    /// fiscal day (§9), and after renewing the certificate.
    pub fn refresh_config(&self, fdms: &dyn Fdms) -> Result<DeviceConfig, EngineError> {
        let request = FdmsRequest {
            device: self.id,
            operation: "GetConfig",
            body: None,
        };
        self.save_config(&fdms::call(fdms, &request)??)
    }

    /// The config that the next receipt is checked against, without asking FDMS.
    /// A day keeps the one it was opened with (§9), even if a newer one is saved.
    pub fn config_in_use(&self) -> Result<ConfigInUse, EngineError> {
        self.transact(|tx| {
            let day = tx.latest_day(self.id)?;
            let day = day.filter(|day| day.state != DayState::Closed);
            let config = match &day {
                Some(day) => tx.config(self.id, day.config_id)?,
                None => tx.latest_config(self.id)?.ok_or(EngineError::NoConfig)?,
            };
            Ok(ConfigInUse {
                day_no: day.map(|day| day.day_no),
                config: DeviceConfig::from_response(&config.response)?,
            })
        })
    }

    /// Asks FDMS where the device stands. Changes nothing.
    pub fn fdms_status(&self, fdms: &dyn Fdms) -> Result<FdmsStatus, EngineError> {
        fdms::status(fdms, self.id)
    }

    /// Where the device stands, without asking FDMS.
    pub fn standing(&self) -> Result<Standing, EngineError> {
        self.transact(|tx| {
            let day = match tx.latest_day(self.id)? {
                Some(day) => {
                    let config = tx.config(self.id, day.config_id)?;
                    let config = DeviceConfig::from_response(&config.response)?;
                    let marked = if day.state == DayState::Closed {
                        Vec::new()
                    } else {
                        tx.marked_receipts(self.id, day.day_no)?
                    };
                    let faulty = marked.into_iter().filter(|(_, response)| {
                        fdms::acknowledgement(response).is_none_or(|it| it.stops_the_close())
                    });
                    Some(StandingDay {
                        day_no: day.day_no,
                        opened_at: day.opened_at,
                        state: day.state,
                        max_hours: config.day_max_hours,
                        warn_hours: config.day_warn_hours,
                        faulty: faulty.map(|(no, _)| no).collect(),
                    })
                }
                None => None,
            };
            let last_global_no = match tx.latest_receipt(self.id)? {
                Some(last) => Some(last.global_no),
                None => tx.starting_point(self.id)?.last_global_no,
            };
            let refused = match tx.queue_head(self.id)?.and_then(|head| head.global_no) {
                Some(no) => tx
                    .receipt(self.id, no)?
                    .filter(|row| row.state == ReceiptState::NeedsAttention)
                    .map(|row| row.global_no),
                None => None,
            };
            Ok(Standing {
                day,
                last_global_no,
                waiting: tx.queue_length(self.id)?,
                refused,
                blocked: tx.blocked(self.id)?,
            })
        })
    }

    /// Compares the machine's clock with FDMS's. While it is more than five
    /// minutes ahead, [`Device::open_day`] and [`Device::submit`] refuse, so call
    /// this before them. It only asks FDMS if the clock looks wrong. Without an
    /// answer nothing is refused, because a shop has to be able to sell offline.
    pub fn check_clock(&self, connection: &Connection) {
        let ahead = connection.clock_ahead(self.id, MOST_AHEAD);
        *self.clock_ahead() = ahead;
    }

    /// The same, for a connection that is new and so has no answer to go by yet.
    /// It always asks FDMS, but waits only a few seconds.
    pub fn ask_clock(&self, connection: &Connection) {
        connection.ask_time(self.id);
        self.check_clock(connection);
    }

    fn clock_ahead(&self) -> MutexGuard<'_, Option<i64>> {
        self.clock_ahead
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Opens a fiscal day. It works without a connection: the message to FDMS
    /// waits in the queue, ahead of the day's receipts.
    pub fn open_day(&self) -> Result<OpenedDay, EngineError> {
        self.transact(|tx| {
            self.not_blocked(tx)?;
            let latest = tx.latest_day(self.id)?;
            if latest.is_some_and(|day| day.state != DayState::Closed) {
                return Err(EngineError::DayAlreadyOpen);
            }
            let config = tx.latest_config(self.id)?.ok_or(EngineError::NoConfig)?;
            let expires = DeviceConfig::from_response(&config.response)?.certificate_valid_till;
            let last_date = match tx.latest_receipt(self.id)? {
                Some(last) => Some(self.read(&last, ChainLink::FirstOfDay)?.fields.date),
                None => None,
            };
            // Receipts have to be dated after the day was opened, so the day
            // itself can't be opened before the last receipt.
            let opened_at = self.date_after(last_date, expires)?;
            let last_day = match latest {
                Some(day) => Some(day.day_no),
                None => tx.starting_point(self.id)?.last_day_no,
            };
            let day_no = after(last_day, FiscalDayNo::FIRST, FiscalDayNo::next)?;
            let day = DayRow {
                day_no,
                opened_at,
                config_id: config.id,
                state: DayState::Opened,
            };
            tx.add_day(self.id, &day, &wire::open_day(day_no, opened_at)?)?;
            Ok(OpenedDay { day_no, opened_at })
        })
    }

    /// Issues a receipt: checks it, numbers it, signs it and saves it. Once this
    /// returns it can be printed, whatever happens next.
    ///
    /// Calling again with the same key and content returns the same receipt.
    pub fn submit(
        &self,
        key: &IdempotencyKey,
        new: &NewReceipt,
    ) -> Result<SavedReceipt, EngineError> {
        let fingerprint = new.fingerprint()?;
        self.transact(|tx| {
            if let Some(used) = tx.receipt_for_key(self.id, key)? {
                if used.fingerprint != fingerprint {
                    return Err(EngineError::KeyReused);
                }
                let row = tx
                    .receipt(self.id, used.global_no)?
                    .ok_or_else(|| StorageError::unreadable("receipt"))?;
                return self.saved(&row);
            }
            let row = self.issue(tx, new)?;
            let counted = self.read(&row, ChainLink::FirstOfDay)?;
            let mut counters = DayCounters::new();
            count(&mut counters, &counted)?;
            tx.add_receipt(self.id, &row, key, &fingerprint, &named(&counters))?;
            self.saved(&row)
        })
    }

    /// A receipt that was issued earlier, if there is one with this number.
    pub fn receipt(&self, no: ReceiptGlobalNo) -> Result<Option<SavedReceipt>, EngineError> {
        self.transact(|tx| {
            let row = tx.receipt(self.id, no)?;
            row.map(|row| self.saved(&row)).transpose()
        })
    }

    /// Checks, numbers and signs a receipt. The caller saves it.
    fn issue(&self, tx: &mut dyn Transaction, new: &NewReceipt) -> Result<ReceiptRow, EngineError> {
        self.not_blocked(tx)?;
        let day = tx
            .latest_day(self.id)?
            .filter(|day| day.state != DayState::Closed)
            .ok_or(EngineError::NoOpenDay)?;
        if !day.state.takes_receipts() {
            return Err(EngineError::DayClosing);
        }
        let latest = tx.latest_config(self.id)?.ok_or(EngineError::NoConfig)?;
        let latest = DeviceConfig::from_response(&latest.response)?;
        let config = tx.config(self.id, day.config_id)?;
        let config = DeviceConfig::from_response(&config.response)?;
        if latest.fiscal.vat_payer != config.fiscal.vat_payer {
            return Err(EngineError::VatStatusChanged);
        }

        let last = tx.latest_receipt(self.id)?;
        let mut not_before = day.opened_at;
        if let Some(last) = &last {
            let last_date = self.read(last, ChainLink::FirstOfDay)?.fields.date;
            not_before = not_before.max(last_date);
        }
        let date = self.date_after(Some(not_before), latest.certificate_valid_till)?;

        if tx.invoice_no_used(self.id, &new.invoice_no)? {
            return Err(EngineError::InvoiceNoUsed(new.invoice_no.clone()));
        }
        let original = match new.change() {
            Some(change) => Some(self.original(tx, change.original)?),
            None => None,
        };
        let (original, original_numbers) = original.unzip();
        let checked = new
            .draft(original)
            .ok_or_else(|| StorageError::unreadable("original receipt"))?
            .check(
                date,
                &config.fiscal,
                &OpenDay {
                    opened: day.opened_at,
                    max_hours: config.day_max_hours,
                },
            )?;

        let last_global_no = match &last {
            Some(last) => Some(last.global_no),
            None => tx.starting_point(self.id)?.last_global_no,
        };
        let global_no = after(
            last_global_no,
            ReceiptGlobalNo::FIRST,
            ReceiptGlobalNo::next,
        )?;
        let (counter, previous) = match &last {
            Some(last) if last.day_no == day.day_no => (
                last.counter.next().ok_or(EngineError::NumbersUsedUp)?,
                ChainLink::After(last.hash),
            ),
            _ => (ReceiptCounter::FIRST, ChainLink::FirstOfDay),
        };

        let fields = checked.number(self.id, global_no, previous);
        let hash = fields.hash();
        let signature = sign(self.signer.as_ref(), &hash)?;
        let request = wire::submit_receipt(
            &checked,
            &fields,
            counter,
            original_numbers.as_ref(),
            &signature,
        )?;
        Ok(ReceiptRow {
            global_no,
            day_no: day.day_no,
            counter,
            invoice_no: new.invoice_no.clone(),
            original: original_numbers.map(|original| original.global_no),
            total: fields.total,
            hash,
            qr_url: receipt_qr_url(
                &config.qr_url,
                self.id,
                date,
                global_no,
                VerificationCode::of(&signature),
            ),
            request,
            state: ReceiptState::Queued,
            response: None,
        })
    }

    pub(crate) fn not_blocked(&self, tx: &mut dyn Transaction) -> Result<(), EngineError> {
        match tx.blocked(self.id)? {
            Some(why) => Err(EngineError::Blocked(why)),
            None => Ok(()),
        }
    }

    /// The date to use now, if the certificate is still valid then.
    fn date_after(
        &self,
        previous: Option<LocalDateTime>,
        certificate_valid_till: LocalDateTime,
    ) -> Result<LocalDateTime, EngineError> {
        if let Some(ahead) = *self.clock_ahead() {
            return Err(EngineError::ClockAhead(ahead));
        }
        let now = self.shared.clock.now().ok_or(EngineError::NoClock)?;
        let date = receipt_date(now, previous)?;
        if date > certificate_valid_till {
            return Err(EngineError::CertificateExpired);
        }
        Ok(date)
    }

    /// The invoice that a note changes, from the saved record.
    fn original(
        &self,
        tx: &mut dyn Transaction,
        no: ReceiptGlobalNo,
    ) -> Result<(Original, OriginalNumbers), EngineError> {
        let row = tx
            .receipt(self.id, no)?
            .ok_or(EngineError::OriginalNotFound(no))?;
        let fields = self.read(&row, ChainLink::FirstOfDay)?.fields;
        if fields.receipt_type != ReceiptType::FiscalInvoice {
            return Err(EngineError::OriginalIsNote(no));
        }
        let remaining = fields
            .total
            .checked_add(tx.notes_total(self.id, no)?)
            .ok_or_else(|| StorageError::unreadable("total of the notes"))?;
        let original = Original {
            date: fields.date,
            currency: fields.currency,
            remaining,
            taxes: fields
                .taxes
                .lines()
                .iter()
                .map(|tax| (tax.tax_id, tax.tax_percent))
                .collect(),
        };
        let numbers = OriginalNumbers {
            global_no: no,
            day_no: row.day_no,
        };
        Ok((original, numbers))
    }

    fn read(&self, row: &ReceiptRow, previous: ChainLink) -> Result<ReadReceipt, StorageError> {
        read(self.id, row, previous)
    }

    /// What to tell the app about a saved receipt. A new one and a repeated one
    /// both come through here, so they can't differ.
    pub(crate) fn saved(&self, row: &ReceiptRow) -> Result<SavedReceipt, EngineError> {
        let ReadReceipt {
            fields, signature, ..
        } = self.read(row, ChainLink::FirstOfDay)?;
        Ok(SavedReceipt {
            state: row.state,
            day_no: row.day_no,
            counter: row.counter,
            global_no: row.global_no,
            date: fields.date,
            currency: fields.currency,
            total: fields.total,
            taxes: fields.taxes,
            hash: row.hash,
            qr_url: row.qr_url.clone(),
            verification_code: VerificationCode::of(&signature),
            fdms: match (row.state, &row.response) {
                (ReceiptState::Accepted | ReceiptState::AcceptedWithErrors, Some(response)) => {
                    let answer = fdms::acknowledgement(response)
                        .ok_or_else(|| StorageError::unreadable("answer from FDMS"))?;
                    Some(answer)
                }
                _ => None,
            },
        })
    }

    /// Does `work` in one transaction, if the device is still this engine's.
    pub(crate) fn transact<T>(
        &self,
        work: impl FnOnce(&mut dyn Transaction) -> Result<T, EngineError>,
    ) -> Result<T, EngineError> {
        self.shared.transact(|tx| {
            if !tx.holds_lock(self.id, self.lock)? {
                return Err(EngineError::LockLost);
            }
            work(tx)
        })
    }
}

/// A getConfig response without the ID that FDMS gives to each answer.
fn content(response: &str) -> Option<serde_json::Value> {
    let mut content: serde_json::Value = serde_json::from_str(response).ok()?;
    content.as_object_mut()?.remove("operationID");
    Some(content)
}

/// The number after `last`, or the first one.
fn after<T>(last: Option<T>, first: T, next: impl Fn(T) -> Option<T>) -> Result<T, EngineError> {
    match last {
        Some(last) => next(last).ok_or(EngineError::NumbersUsedUp),
        None => Ok(first),
    }
}

fn read(
    device: DeviceId,
    row: &ReceiptRow,
    previous: ChainLink,
) -> Result<ReadReceipt, StorageError> {
    wire::read_receipt(device, previous, &row.request)
        .ok_or_else(|| StorageError::unreadable("receipt request"))
}

fn count(counters: &mut DayCounters, receipt: &ReadReceipt) -> Result<(), EngineError> {
    let fields = &receipt.fields;
    counters.add_receipt(
        fields.receipt_type,
        fields.currency,
        &fields.taxes,
        &receipt.payments,
    )?;
    Ok(())
}

/// The counters under the names they are saved with. Zeros are left out.
fn named(counters: &DayCounters) -> BTreeMap<String, Cents> {
    let name = |key| match key {
        CounterKey::ByTax {
            counter,
            currency,
            tax_id,
            tax_percent,
        } => {
            let percent = tax_percent.map_or_else(|| "exempt".to_owned(), |p| p.to_string());
            format!("{} {currency} {tax_id} {percent}", counter.signing_name())
        }
        CounterKey::Balance {
            currency,
            money_type,
        } => format!(
            "BALANCEBYMONEYTYPE {currency} {}",
            money_type.signing_name()
        ),
    };
    counters
        .non_zero()
        .map(|(key, value)| (name(key), value))
        .collect()
}

/// Recomputes a day's chain and totals from the saved requests, and compares
/// them with what was saved beside them. Returns the totals and the last
/// receipt's counter.
pub(crate) fn check_day(
    tx: &mut dyn Transaction,
    device: DeviceId,
    day_no: FiscalDayNo,
) -> Result<(DayCounters, Option<ReceiptCounter>), EngineError> {
    let mut previous: Option<ReceiptRow> = None;
    let mut counters = DayCounters::new();
    for row in tx.day_receipts(device, day_no)? {
        let at = row.global_no;
        let broken = |what| EngineError::ChainBroken { at, what };
        let (link, counter, global_no) = match &previous {
            None => (ChainLink::FirstOfDay, Some(ReceiptCounter::FIRST), Some(at)),
            Some(last) => (
                ChainLink::After(last.hash),
                last.counter.next(),
                last.global_no.next(),
            ),
        };
        if Some(row.counter) != counter || Some(at) != global_no {
            return Err(broken("a number is missing before it"));
        }
        let receipt = read(device, &row, link).map_err(|_| broken("its request can't be read"))?;
        let fields = &receipt.fields;
        if fields.global_no != at || receipt.counter != row.counter || fields.total != row.total {
            return Err(broken("its request doesn't match its record"));
        }
        if fields.hash() != row.hash || receipt.hash != row.hash {
            return Err(broken("its hash is wrong"));
        }
        count(&mut counters, &receipt)?;
        previous = Some(row);
    }
    if let Some(last) = &previous {
        let mut saved = tx.counters(device, day_no)?;
        saved.retain(|_, value| *value != Cents::ZERO);
        if saved != named(&counters) {
            return Err(EngineError::ChainBroken {
                at: last.global_no,
                what: "the day's totals don't match its receipts",
            });
        }
    }
    Ok((counters, previous.map(|last| last.counter)))
}
