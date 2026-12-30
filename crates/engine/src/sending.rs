//! Sending the queue to FDMS, closing days, and noticing that FDMS knows more.
//!
//! No transaction is open during a call, so receipts can be issued meanwhile.
//! What is about to be sent is saved first and FDMS's answer after, so a crash
//! at any point leaves a message that is simply sent again.

use std::sync::{MutexGuard, PoisonError};

use tela_fiscal_core::{FiscalDay, FiscalDayNo, ReceiptGlobalNo, sign};

use crate::device::{Device, check_day};
use crate::error::EngineError;
use crate::fdms::{self, Fdms, FdmsDay, FdmsRequest, FdmsStatus, Refusal};
use crate::receipt::{ReceiptState, SavedReceipt};
use crate::storage::{DayRow, DayState, QueueRow, StorageError};
use crate::wire;

/// What one call to [`Device::send_next`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sent {
    /// Nothing was waiting.
    Nothing,
    /// FDMS knows that this day is open.
    DayOpened(FiscalDayNo),
    /// FDMS has this receipt, perhaps with problems.
    Receipt(Box<SavedReceipt>),
}

/// How far closing a day has got.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Closing {
    /// FDMS is still working on it. Ask again in a while.
    InProgress,
    /// The day is closed.
    Closed(FiscalDayNo),
    /// FDMS found something wrong. The day takes receipts again, and can be
    /// closed again.
    Failed {
        /// FDMS's code, such as `CountersMismatch` (§5.4.9), or nothing if it
        /// gave none.
        code: String,
    },
}

impl Device {
    /// Sends the next message in the queue and saves FDMS's answer. Call it
    /// until it returns [`Sent::Nothing`]. After an error, wait a while and call
    /// it again: whatever FDMS got the first time, it gets the same bytes.
    ///
    /// The first call also compares FDMS's numbers with this database's.
    pub fn send_next(&self, fdms: &dyn Fdms) -> Result<Sent, EngineError> {
        let _talking = self.talk(fdms)?;
        let next = self.transact(|tx| {
            self.not_blocked(tx)?;
            let Some(item) = tx.queue_head(self.id)? else {
                return Ok(None);
            };
            let body = match item.global_no {
                None => tx.open_request(self.id, item.day_no)?,
                Some(no) => {
                    let row = tx
                        .receipt(self.id, no)?
                        .ok_or_else(|| StorageError::unreadable("receipt"))?;
                    if row.state == ReceiptState::NeedsAttention {
                        return Err(EngineError::NeedsAttention(no));
                    }
                    row.request
                }
            };
            tx.mark_sent(self.id, &item)?;
            Ok(Some((item, body)))
        })?;
        match next {
            None => Ok(Sent::Nothing),
            Some((item, body)) => match item.global_no {
                None => self.send_open_day(fdms, &item, &body),
                Some(no) => self.send_receipt(fdms, &item, no, &body),
            },
        }
    }

    /// Lets a receipt that FDMS refused be sent once more, such as after ZIMRA
    /// has fixed a fault. The receipt itself doesn't change.
    pub fn try_again(&self, no: ReceiptGlobalNo) -> Result<(), EngineError> {
        self.transact(|tx| {
            let row = tx.receipt(self.id, no)?;
            match row {
                Some(row) if row.state == ReceiptState::NeedsAttention => {
                    let response = row.response.unwrap_or_default();
                    tx.set_receipt_state(self.id, no, ReceiptState::Sending, &response)?;
                }
                _ => {}
            }
            Ok(())
        })
    }

    /// Closes the fiscal day, or finds out how an earlier attempt went. FDMS
    /// takes a while, so call it again for as long as it returns
    /// [`Closing::InProgress`].
    ///
    /// Everything in the queue has to be sent first.
    pub fn close_day(&self, fdms: &dyn Fdms) -> Result<Closing, EngineError> {
        let _talking = self.talk(fdms)?;
        // Asked before the day stops taking receipts, so that trying to close
        // it without a connection doesn't stop the shop from selling. It also
        // tells whether FDMS got the request in an earlier attempt.
        let status = fdms::status(fdms, self.id)?;
        let day = self.start_close()?;
        let waiting = matches!(
            (status.day, day.state),
            (FdmsDay::Opened, _)
                | (
                    FdmsDay::CloseFailed,
                    DayState::Opened | DayState::CloseFailed
                )
        );
        if !waiting || status.last_day_no != Some(day.day_no) {
            return self.closing(day.day_no, &status);
        }
        let body = self.transact(|tx| Ok(tx.close_request(self.id, day.day_no)?))?;
        let request = FdmsRequest {
            device: self.id,
            operation: "CloseDay",
            body: Some(&body),
        };
        match fdms::call(fdms, &request)? {
            Ok(_) => Ok(Closing::InProgress),
            // It is closing or closed already, so FDMS's status has the answer.
            Err(refusal) if ["FISC03", "FISC04"].contains(&refusal.code.as_str()) => {
                self.closing(day.day_no, &fdms::status(fdms, self.id)?)
            }
            // The day stays open at FDMS (§4.11), so it does here too.
            Err(refusal) if refusal.status == 400 || refusal.status == 422 => {
                self.transact(|tx| {
                    let state = DayState::CloseFailed;
                    Ok(tx.set_day_state(self.id, day.day_no, state, &refusal.body)?)
                })?;
                Ok(Closing::Failed { code: refusal.code })
            }
            Err(refusal) => Err(refusal.into()),
        }
    }

    /// Saves a signed closeDay request, unless one is already on its way.
    /// Returns the day as it was before.
    fn start_close(&self) -> Result<DayRow, EngineError> {
        self.transact(|tx| {
            self.not_blocked(tx)?;
            let day = tx
                .latest_day(self.id)?
                .filter(|day| day.state != DayState::Closed)
                .ok_or(EngineError::NoOpenDay)?;
            if day.state.takes_receipts() {
                if tx.queue_head(self.id)?.is_some() {
                    return Err(EngineError::NotAllSent);
                }
                let (counters, last) = check_day(tx, self.id, day.day_no)?;
                let closing = FiscalDay {
                    device_id: self.id,
                    day_no: day.day_no,
                    opened_on: day.opened_at.date(),
                    counters,
                };
                let signature = sign(self.signer.as_ref(), &closing.hash())?;
                let receipts = last.map_or(0, |last| last.get());
                let request = wire::close_day(&closing, receipts, &signature)?;
                tx.start_close(self.id, day.day_no, &request)?;
            }
            Ok(day)
        })
    }

    /// Saves what FDMS says about a day that is being closed.
    fn closing(&self, day_no: FiscalDayNo, status: &FdmsStatus) -> Result<Closing, EngineError> {
        if status.last_day_no != Some(day_no) {
            return Err(EngineError::UnreadableAnswer("GetStatus"));
        }
        let (state, closing) = match status.day {
            FdmsDay::CloseInitiated | FdmsDay::Opened => return Ok(Closing::InProgress),
            FdmsDay::Closed => (DayState::Closed, Closing::Closed(day_no)),
            FdmsDay::CloseFailed => {
                let code = status.closing_error.clone().unwrap_or_default();
                (DayState::CloseFailed, Closing::Failed { code })
            }
        };
        self.transact(|tx| Ok(tx.set_day_state(self.id, day_no, state, &status.body)?))?;
        Ok(closing)
    }

    fn send_open_day(
        &self,
        fdms: &dyn Fdms,
        item: &QueueRow,
        body: &str,
    ) -> Result<Sent, EngineError> {
        let request = FdmsRequest {
            device: self.id,
            operation: "OpenDay",
            body: Some(body),
        };
        match fdms::call(fdms, &request)? {
            Ok(answer) => {
                if fdms::opened_day(&answer) != Some(item.day_no) {
                    return Err(EngineError::UnreadableAnswer("OpenDay"));
                }
            }
            // FDMS doesn't recognise a repeated openDay, so after a lost answer
            // it says that a day is already open. That is fine if it is this one.
            Err(refusal) if refusal.code == "FISC01" => {
                let status = fdms::status(fdms, self.id)?;
                if status.day != FdmsDay::Opened || status.last_day_no != Some(item.day_no) {
                    return Err(refusal.into());
                }
            }
            Err(refusal) => return Err(refusal.into()),
        }
        self.transact(|tx| Ok(tx.remove_from_queue(self.id, item)?))?;
        Ok(Sent::DayOpened(item.day_no))
    }

    fn send_receipt(
        &self,
        fdms: &dyn Fdms,
        item: &QueueRow,
        no: ReceiptGlobalNo,
        body: &str,
    ) -> Result<Sent, EngineError> {
        let request = FdmsRequest {
            device: self.id,
            operation: "SubmitReceipt",
            body: Some(body),
        };
        match fdms::call(fdms, &request)? {
            Ok(answer) => {
                let read = fdms::acknowledgement(&answer)
                    .ok_or(EngineError::UnreadableAnswer("SubmitReceipt"))?;
                let state = if read.problems.is_empty() {
                    ReceiptState::Accepted
                } else {
                    ReceiptState::AcceptedWithErrors
                };
                self.transact(|tx| {
                    tx.set_receipt_state(self.id, no, state, &answer)?;
                    tx.remove_from_queue(self.id, item)?;
                    let row = tx
                        .receipt(self.id, no)?
                        .ok_or_else(|| StorageError::unreadable("receipt"))?;
                    Ok(Sent::Receipt(Box::new(self.saved(&row)?)))
                })
            }
            Err(refusal) if is_about_the_receipt(&refusal) => {
                self.transact(|tx| {
                    let state = ReceiptState::NeedsAttention;
                    Ok(tx.set_receipt_state(self.id, no, state, &refusal.body)?)
                })?;
                Err(EngineError::NeedsAttention(no))
            }
            Err(refusal) => Err(refusal.into()),
        }
    }

    /// Compares FDMS's last numbers with the last ones sent from here (section
    /// 8.3 of DESIGN.md). Having more here is normal after an outage. Having
    /// more there means that this isn't the newest copy of the database.
    fn compare(&self, fdms: &dyn Fdms) -> Result<(), EngineError> {
        let status = fdms::status(fdms, self.id)?;
        self.transact(|tx| {
            // Compared with what was sent, not with what was issued. After an
            // old backup is restored, new receipts could have reused the numbers.
            let sent = tx.last_sent(self.id)?;
            let ahead = if status.last_global_no > sent.last_global_no {
                Some("receipts")
            } else if status.last_day_no > sent.last_day_no {
                Some("fiscal days")
            } else {
                None
            };
            let why = ahead.map(|what| {
                format!(
                    "FDMS has {what} that are missing here, so an old copy of the database may \
                     have been restored; put the newest copy back"
                )
            });
            tx.set_blocked(self.id, why.as_deref())?;
            if why.is_some() {
                return Ok(());
            }
            // The day may have been closed by hand in ZIMRA's portal.
            if let Some(day) = tx.latest_day(self.id)?
                && day.state != DayState::Closed
                && status.day == FdmsDay::Closed
                && status.last_day_no == Some(day.day_no)
                && tx.queue_head(self.id)?.is_none()
            {
                tx.set_day_state(self.id, day.day_no, DayState::Closed, &status.body)?;
            }
            Ok(())
        })
    }

    /// Waits for any other call to FDMS to finish. The first time, compares its
    /// numbers with this database's.
    fn talk(&self, fdms: &dyn Fdms) -> Result<MutexGuard<'_, bool>, EngineError> {
        let mut compared = self.talking.lock().unwrap_or_else(PoisonError::into_inner);
        if !*compared {
            self.compare(fdms)?;
            *compared = true;
        }
        Ok(compared)
    }
}

/// Whether FDMS found fault with the receipt, rather than with the device, the
/// day or itself.
fn is_about_the_receipt(refusal: &Refusal) -> bool {
    refusal.status == 400 || refusal.code == "RCPT02"
}
