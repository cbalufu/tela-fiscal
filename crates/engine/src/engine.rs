//! Opening a database and the devices in it.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use tela_fiscal_core::{DeviceId, FiscalDayNo, ReceiptGlobalNo, Signer};

use crate::clock::{Clock, SystemClock};
use crate::connection::{DeviceCertificate, Registration};
use crate::device::Device;
use crate::error::{EngineError, OpenError};
use crate::fdms::{self, Fdms, FdmsDay};
use crate::storage::{StartingPoint, Storage, Transaction};

/// The last numbers used before Tela took over a device. Leave them out for a
/// device that has never issued a receipt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LastNumbers {
    /// The last fiscal day. It must be closed.
    pub day_no: Option<FiscalDayNo>,
    /// The last receipt's global number.
    pub global_no: Option<ReceiptGlobalNo>,
}

/// An open database. Only one engine can have it open at a time.
pub struct Engine {
    pub(crate) shared: Arc<Shared>,
}

/// What the engine and its devices share.
pub(crate) struct Shared {
    storage: Mutex<Box<dyn Storage>>,
    pub(crate) clock: Box<dyn Clock>,
    /// Set after a save whose result is unknown.
    stopped: AtomicBool,
}

impl Engine {
    /// Opens a SQLite database, or makes a new one. Updates its tables if they
    /// are from an older Tela, after copying the file.
    #[cfg(feature = "sqlite")]
    pub fn open(path: impl AsRef<Path>) -> Result<Self, OpenError> {
        Self::open_with_clock(path, SystemClock)
    }

    /// The same, with another source for the time.
    #[cfg(feature = "sqlite")]
    pub fn open_with_clock(
        path: impl AsRef<Path>,
        clock: impl Clock + 'static,
    ) -> Result<Self, OpenError> {
        let storage = crate::storage::sqlite::Sqlite::open(path.as_ref())?;
        Ok(Self::with_storage(Box::new(storage), Box::new(clock)))
    }

    pub(crate) fn with_storage(storage: Box<dyn Storage>, clock: Box<dyn Clock>) -> Self {
        Self {
            shared: Arc::new(Shared {
                storage: Mutex::new(storage),
                clock,
                stopped: AtomicBool::new(false),
            }),
        }
    }

    /// Adds a device that is registered with FDMS.
    pub fn add_device(&self, device: DeviceId, last: LastNumbers) -> Result<(), EngineError> {
        let start = StartingPoint {
            last_day_no: last.day_no,
            last_global_no: last.global_no,
        };
        self.shared.transact(|tx| {
            if tx.add_device(device, start)? {
                Ok(())
            } else {
                Err(EngineError::DeviceExists(device))
            }
        })
    }

    /// Adds a device, and continues from the last numbers that FDMS has. Its last
    /// fiscal day must be closed.
    ///
    /// If the device was used before and a day was closed by hand, FDMS can
    /// report a lower receipt number than was used. So give the last one that
    /// the earlier client issued, if it is known: the higher of the two counts.
    pub fn add_device_from_fdms(
        &self,
        device: DeviceId,
        fdms: &dyn Fdms,
        last_used: Option<ReceiptGlobalNo>,
    ) -> Result<LastNumbers, EngineError> {
        let status = fdms::status(fdms, device)?;
        if status.day != FdmsDay::Closed {
            return Err(EngineError::DayOpenAtFdms);
        }
        let last = LastNumbers {
            day_no: status.last_day_no,
            global_no: status.last_global_no.max(last_used),
        };
        self.add_device(device, last)?;
        Ok(last)
    }

    /// Saves what ZIMRA has on record for a device. The environment of a device
    /// that was saved before can't change.
    pub fn save_registration(&self, registration: &Registration) -> Result<(), EngineError> {
        self.shared
            .transact(|tx| Ok(tx.set_registration(registration)?))
    }

    /// The registration saved for a device.
    pub fn registration(&self, device: DeviceId) -> Result<Option<Registration>, EngineError> {
        self.shared.transact(|tx| Ok(tx.registration(device)?))
    }

    /// Every device that was ever registered from this database, whether or not
    /// registering finished.
    pub fn registered(&self) -> Result<Vec<DeviceId>, EngineError> {
        self.shared.transact(|tx| Ok(tx.registered()?))
    }

    /// The device's latest certificate, if it has been registered.
    pub fn certificate(&self, device: DeviceId) -> Result<Option<DeviceCertificate>, EngineError> {
        let pem = self
            .shared
            .transact(|tx| Ok(tx.latest_certificate(device)?))?;
        Ok(pem
            .map(|pem| DeviceCertificate::from_pem(&pem))
            .transpose()?)
    }

    /// Takes a device over and checks the records of its current day. A
    /// [`Device`] taken earlier can't save anything from then on.
    pub fn device(&self, device: DeviceId, signer: Arc<dyn Signer>) -> Result<Device, EngineError> {
        Device::take(Arc::clone(&self.shared), device, signer)
    }
}

impl Shared {
    /// Does `work` in one transaction, and saves it only if it succeeds.
    pub(crate) fn transact<T>(
        &self,
        work: impl FnOnce(&mut dyn Transaction) -> Result<T, EngineError>,
    ) -> Result<T, EngineError> {
        // A panic can't leave a transaction half done: dropping it undid it.
        let mut storage = self.storage.lock().unwrap_or_else(PoisonError::into_inner);
        // Read after the lock is taken, so a failure just before is seen.
        if self.stopped.load(Ordering::SeqCst) {
            return Err(EngineError::Stopped);
        }
        let mut transaction = storage.begin()?;
        let result = work(transaction.as_mut())?;
        transaction.commit().map_err(|error| {
            // The database may have written it before failing, and may lose
            // later writes too. Opening it again finds out what is there.
            self.stopped.store(true, Ordering::SeqCst);
            EngineError::SaveUncertain(error)
        })?;
        Ok(result)
    }
}
