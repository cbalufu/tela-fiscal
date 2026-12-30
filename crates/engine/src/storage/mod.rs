//! The one interface between the engine and a database.
//!
//! Each supported database implements [`Storage`] with its own SQL. The rules
//! about numbering and signing stay in `device.rs`, so every database gets the
//! same ones.

use std::collections::BTreeMap;
use std::error::Error;

use tela_fiscal_core::{
    Cents, DeviceId, FiscalDayNo, FiscalHash, InvoiceNo, LocalDateTime, ReceiptCounter,
    ReceiptGlobalNo,
};

use crate::connection::Registration;
use crate::receipt::{IdempotencyKey, ReceiptState};

pub(crate) mod migrate;
#[cfg(feature = "sqlite")]
pub(crate) mod sqlite;

/// The database failed, or holds something Tela can't read. The message never
/// includes what a receipt says.
#[derive(Debug, thiserror::Error)]
#[error("the database failed: {0}")]
pub struct StorageError(#[source] Box<dyn Error + Send + Sync>);

impl StorageError {
    pub(crate) fn new(error: impl Into<Box<dyn Error + Send + Sync>>) -> Self {
        Self(error.into())
    }

    /// A saved value that Tela would never have written.
    pub(crate) fn unreadable(what: &str) -> Self {
        Self::new(format!("the saved {what} can't be read"))
    }
}

pub(crate) type Result<T, E = StorageError> = std::result::Result<T, E>;

/// Which taking of the device lock an engine holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LockNo(pub(crate) i64);

/// Where a device's numbering stood when Tela took it over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StartingPoint {
    pub(crate) last_day_no: Option<FiscalDayNo>,
    pub(crate) last_global_no: Option<ReceiptGlobalNo>,
}

/// A saved getConfig response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConfigRow {
    pub(crate) id: i64,
    pub(crate) response: String,
}

/// How far a fiscal day has got (section 7.6 of DESIGN.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DayState {
    /// It takes receipts.
    Opened,
    /// It is being closed, and takes no receipts.
    CloseInitiated,
    /// FDMS found a mistake in the close. It takes receipts again.
    CloseFailed,
    /// FDMS has closed it.
    Closed,
}

impl DayState {
    /// The name used in the database and the API.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Opened => "opened",
            Self::CloseInitiated => "close_initiated",
            Self::CloseFailed => "close_failed",
            Self::Closed => "closed",
        }
    }

    /// Whether receipts can be issued. FDMS takes them after a failed close.
    pub(crate) const fn takes_receipts(self) -> bool {
        matches!(self, Self::Opened | Self::CloseFailed)
    }

    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "opened" => Self::Opened,
            "close_initiated" => Self::CloseInitiated,
            "close_failed" => Self::CloseFailed,
            "closed" => Self::Closed,
            _ => return None,
        })
    }
}

/// A saved fiscal day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DayRow {
    pub(crate) day_no: FiscalDayNo,
    pub(crate) opened_at: LocalDateTime,
    pub(crate) config_id: i64,
    pub(crate) state: DayState,
}

/// A saved receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReceiptRow {
    pub(crate) global_no: ReceiptGlobalNo,
    pub(crate) day_no: FiscalDayNo,
    pub(crate) counter: ReceiptCounter,
    pub(crate) invoice_no: InvoiceNo,
    pub(crate) original: Option<ReceiptGlobalNo>,
    pub(crate) total: Cents,
    pub(crate) hash: FiscalHash,
    pub(crate) qr_url: String,
    pub(crate) request: String,
    pub(crate) state: ReceiptState,
    pub(crate) response: Option<String>,
}

/// One message waiting to be sent: a receipt, or the opening of its day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct QueueRow {
    pub(crate) day_no: FiscalDayNo,
    pub(crate) global_no: Option<ReceiptGlobalNo>,
}

/// Which receipt an idempotency key belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeyRow {
    pub(crate) fingerprint: String,
    pub(crate) global_no: ReceiptGlobalNo,
}

/// A database that Tela can keep its records in.
pub(crate) trait Storage: Send {
    /// Starts a transaction that nothing else can write during.
    fn begin(&mut self) -> Result<Box<dyn Transaction + '_>>;
}

/// Changes that are saved together or not at all. Dropping one undoes it.
pub(crate) trait Transaction {
    /// Adds a device. `false` if it is already there.
    fn add_device(&mut self, device: DeviceId, start: StartingPoint) -> Result<bool>;
    /// Takes the device lock from whoever had it. `None` if there is no such
    /// device.
    fn take_lock(&mut self, device: DeviceId) -> Result<Option<LockNo>>;
    /// Whether this is still the latest lock. Holds it until the end of the
    /// transaction.
    fn holds_lock(&mut self, device: DeviceId, lock: LockNo) -> Result<bool>;
    fn starting_point(&mut self, device: DeviceId) -> Result<StartingPoint>;

    /// Adds or updates how a device is registered.
    fn set_registration(&mut self, registration: &Registration) -> Result<()>;
    fn registration(&mut self, device: DeviceId) -> Result<Option<Registration>>;
    /// Every device that was ever registered from here.
    fn registered(&mut self) -> Result<Vec<DeviceId>>;
    fn add_certificate(&mut self, device: DeviceId, pem: &str) -> Result<()>;
    fn latest_certificate(&mut self, device: DeviceId) -> Result<Option<String>>;

    fn add_config(&mut self, device: DeviceId, response: &str) -> Result<()>;
    fn latest_config(&mut self, device: DeviceId) -> Result<Option<ConfigRow>>;
    fn config(&mut self, device: DeviceId, id: i64) -> Result<ConfigRow>;

    /// Saves a new day and queues its openDay request.
    fn add_day(&mut self, device: DeviceId, day: &DayRow, request: &str) -> Result<()>;
    fn latest_day(&mut self, device: DeviceId) -> Result<Option<DayRow>>;

    /// Saves a receipt with its key, adds it to the counters and queues it.
    fn add_receipt(
        &mut self,
        device: DeviceId,
        receipt: &ReceiptRow,
        key: &IdempotencyKey,
        fingerprint: &str,
        counters: &BTreeMap<String, Cents>,
    ) -> Result<()>;
    fn receipt_for_key(&mut self, device: DeviceId, key: &IdempotencyKey)
    -> Result<Option<KeyRow>>;
    fn receipt(&mut self, device: DeviceId, no: ReceiptGlobalNo) -> Result<Option<ReceiptRow>>;
    fn latest_receipt(&mut self, device: DeviceId) -> Result<Option<ReceiptRow>>;
    /// The receipts of a day, in order.
    fn day_receipts(&mut self, device: DeviceId, day: FiscalDayNo) -> Result<Vec<ReceiptRow>>;
    /// The receipts of a day that FDMS found something wrong with, in order,
    /// with its answers.
    fn marked_receipts(
        &mut self,
        device: DeviceId,
        day: FiscalDayNo,
    ) -> Result<Vec<(ReceiptGlobalNo, String)>>;
    fn invoice_no_used(&mut self, device: DeviceId, invoice_no: &InvoiceNo) -> Result<bool>;
    /// The sum of the notes that change a receipt.
    fn notes_total(&mut self, device: DeviceId, original: ReceiptGlobalNo) -> Result<Cents>;
    /// The running totals of a day.
    fn counters(&mut self, device: DeviceId, day: FiscalDayNo) -> Result<BTreeMap<String, Cents>>;

    /// How many messages are waiting to be sent.
    fn queue_length(&mut self, device: DeviceId) -> Result<u32>;
    /// The next message to send.
    fn queue_head(&mut self, device: DeviceId) -> Result<Option<QueueRow>>;
    fn open_request(&mut self, device: DeviceId, day: FiscalDayNo) -> Result<String>;
    /// Notes that a message is about to be sent.
    fn mark_sent(&mut self, device: DeviceId, item: &QueueRow) -> Result<()>;
    /// Takes a message that FDMS has accepted off the queue.
    fn remove_from_queue(&mut self, device: DeviceId, item: &QueueRow) -> Result<()>;
    fn set_receipt_state(
        &mut self,
        device: DeviceId,
        no: ReceiptGlobalNo,
        state: ReceiptState,
        response: &str,
    ) -> Result<()>;
    /// The highest numbers that FDMS could have from this database.
    fn last_sent(&mut self, device: DeviceId) -> Result<StartingPoint>;

    /// Saves a closeDay request and stops the day from taking receipts.
    fn start_close(&mut self, device: DeviceId, day: FiscalDayNo, request: &str) -> Result<()>;
    fn close_request(&mut self, device: DeviceId, day: FiscalDayNo) -> Result<String>;
    fn set_day_state(
        &mut self,
        device: DeviceId,
        day: FiscalDayNo,
        state: DayState,
        response: &str,
    ) -> Result<()>;

    fn blocked(&mut self, device: DeviceId) -> Result<Option<String>>;
    fn set_blocked(&mut self, device: DeviceId, why: Option<&str>) -> Result<()>;

    /// Saves everything. Once this returns, a power cut can't undo it.
    fn commit(self: Box<Self>) -> Result<()>;
}
