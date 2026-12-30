//! Why the engine refused or stopped.

use tela_fiscal_core::{
    ClockBehind, CounterError, DeviceId, InvoiceNo, Problems, ReceiptGlobalNo, SignError,
};

use crate::config::ConfigError;
use crate::connection::CertificateError;
use crate::storage::StorageError;

/// Why the database could not be opened. Nothing was changed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum OpenError {
    /// Another engine has it open.
    #[error("another Tela engine is using this database")]
    InUse,
    /// It holds tables that Tela didn't make.
    #[error("this is not a Tela database")]
    NotTela,
    /// A newer Tela has used it.
    #[error(
        "the database is at version {found}, but this Tela only knows up to {known}; update Tela"
    )]
    TooNew {
        /// The database's version.
        found: u32,
        /// The newest version this build knows.
        known: u32,
    },
    /// A migration that has already run is not the one this build has.
    #[error("migration {0} is not the one that this database was made with")]
    MigrationChanged(u32),
    /// The database won't promise that a saved receipt survives a power cut.
    #[error("the database can't confirm that a save is on disk")]
    NotDurable,
    /// SQLite's own check found damage.
    #[error("the database file is damaged; restore a backup, and check with FDMS before signing")]
    Damaged,
    /// A migration would have changed receipts, so it was undone.
    #[error("migration {0} would have changed saved receipts, so it was undone")]
    ReceiptsChanged(u32),
    /// A file could not be read or written.
    #[error("a file could not be read or written: {0}")]
    File(#[from] std::io::Error),
    /// The database failed.
    #[error(transparent)]
    Storage(#[from] StorageError),
}

/// Why the engine did not do what was asked. Unless it says otherwise, nothing
/// was saved and no number was used.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum EngineError {
    /// The device was never added.
    #[error("device {0} is not in this database")]
    UnknownDevice(DeviceId),
    /// The device was added before.
    #[error("device {0} is already in this database")]
    DeviceExists(DeviceId),
    /// The device has no registration in this database.
    #[error("device {0} was not registered from this database")]
    NotRegistered(DeviceId),
    /// FDMS's certificate for the device can't be used.
    #[error(transparent)]
    Certificate(#[from] CertificateError),
    /// Only the client that issued a day's receipts can close it, so that has to
    /// happen before Tela takes the device over.
    #[error("FDMS has a fiscal day open for this device; close it first")]
    DayOpenAtFdms,
    /// FDMS's config has not been saved.
    #[error("there is no FDMS config for this device yet")]
    NoConfig,
    /// The config can't be used.
    #[error(transparent)]
    Config(#[from] ConfigError),
    /// The last fiscal day has not been closed.
    #[error("a fiscal day is already open")]
    DayAlreadyOpen,
    /// A receipt needs an open day.
    #[error("no fiscal day is open")]
    NoOpenDay,
    /// The day is being closed, so it takes no more receipts.
    #[error("the fiscal day is being closed")]
    DayClosing,
    /// The day can't be closed until FDMS has all of it.
    #[error("some messages have not been sent to FDMS yet; send them before closing the day")]
    NotAllSent,
    /// FDMS has records that this database doesn't. Usually an old backup was
    /// restored. Nothing can be signed until the newer database is back.
    #[error("signing is blocked: {0}")]
    Blocked(String),
    /// FDMS gave no answer. It may have the message, and sending it again is
    /// safe.
    #[error("FDMS did not answer: {0}")]
    NoAnswer(String),
    /// FDMS answered with something that isn't in the spec.
    #[error("FDMS's answer to {0} can't be read")]
    UnreadableAnswer(&'static str),
    /// FDMS refused for a reason that isn't about the receipt, such as an
    /// outage, a device that isn't active or an old certificate.
    #[error("FDMS refused {operation} with status {status} {code}")]
    FdmsRefused {
        /// What was asked.
        operation: &'static str,
        /// The HTTP status.
        status: u16,
        /// FDMS's error code, or nothing if it gave none.
        code: String,
    },
    /// FDMS will never take this receipt as it is. Nothing after it can be sent.
    #[error(
        "FDMS refused receipt {0} itself; it has to be sorted out before anything else is sent"
    )]
    NeedsAttention(ReceiptGlobalNo),
    /// The idempotency key belongs to another receipt.
    #[error("this idempotency key was used for a receipt with different content")]
    KeyReused,
    /// The receipt breaks FDMS's rules.
    #[error("the receipt can't be issued: {0}")]
    Refused(#[from] Problems),
    /// The invoice number belongs to another receipt (RCPT013).
    #[error("invoice number {} is already on another receipt (RCPT013)", .0.as_str())]
    InvoiceNoUsed(InvoiceNo),
    /// The receipt that a note changes was not issued here (RCPT032).
    #[error("there is no receipt {0} to credit or debit (RCPT032)")]
    OriginalNotFound(ReceiptGlobalNo),
    /// A note can only change an invoice.
    #[error("receipt {0} is itself a credit or debit note")]
    OriginalIsNote(ReceiptGlobalNo),
    /// The taxpayer's VAT status changed after the day was opened (§9).
    #[error("the taxpayer's VAT status has changed; close the fiscal day and open a new one")]
    VatStatusChanged,
    /// The device certificate has expired.
    #[error("the device certificate has expired")]
    CertificateExpired,
    /// The machine's clock is this many seconds ahead of FDMS's. A receipt with
    /// the wrong date can't be taken back.
    #[error(
        "this machine's clock is {0} seconds ahead of ZIMRA's; set it right before issuing receipts"
    )]
    ClockAhead(i64),
    /// The machine's clock gives no usable date.
    #[error("the clock can't be read")]
    NoClock,
    /// The clock is behind the last receipt.
    #[error(transparent)]
    ClockBehind(#[from] ClockBehind),
    /// The largest number FDMS can hold has been used.
    #[error("there are no numbers left")]
    NumbersUsedUp,
    /// The receipt could not be signed.
    #[error(transparent)]
    Sign(#[from] SignError),
    /// The receipt could not be counted.
    #[error(transparent)]
    Count(#[from] CounterError),
    /// The saved receipts of the current day don't fit together.
    #[error("the saved records of this device don't agree at receipt {at}: {what}")]
    ChainBroken {
        /// The first receipt that is wrong, or the last if it is the totals.
        at: ReceiptGlobalNo,
        /// What is wrong with it.
        what: &'static str,
    },
    /// Another engine has taken this device over.
    #[error("another engine has taken over this device")]
    LockLost,
    /// A save failed in a way that leaves its result unknown. The receipt may
    /// have been saved. Open the engine again, then repeat the call with the
    /// same idempotency key.
    #[error("a save may or may not have finished: {0}")]
    SaveUncertain(StorageError),
    /// An earlier save ended in [`EngineError::SaveUncertain`].
    #[error("the engine stopped after an uncertain save; open it again")]
    Stopped,
    /// The database failed.
    #[error(transparent)]
    Storage(#[from] StorageError),
}
