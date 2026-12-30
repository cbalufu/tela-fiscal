//! Tela's engine: it numbers, signs and saves receipts for a fiscal device.
//!
//! A receipt is saved, together with its number, before anyone is told about
//! it. After a crash or a power cut, either all of it is there or none of it.
//!
//! Messages wait in a queue until [`Device::send_next`] has FDMS's answer. A
//! [`Connection`] is the real way there. Anything that implements [`Fdms`] works.
//!
//! Not affiliated with or endorsed by ZIMRA.

mod clock;
mod config;
mod connection;
mod device;
mod engine;
mod error;
mod fdms;
mod receipt;
mod sending;
mod software_key;
mod storage;
#[cfg(test)]
mod tests;
mod wire;

pub use clock::{Clock, SystemClock};
pub use config::{Address, ConfigError, DeviceConfig, ListedTax, Seller};
pub use connection::{
    ActivationKey, CertificateError, Connection, DeviceCertificate, DeviceModel, Environment,
    Registrar, Registration, Server, Taxpayer,
};
pub use device::{ConfigInUse, Device, Standing, StandingDay};
pub use engine::{Engine, LastNumbers};
pub use error::{EngineError, OpenError};
pub use fdms::{Fdms, FdmsAnswer, FdmsDay, FdmsRequest, FdmsStatus};
pub use receipt::{
    Acknowledgement, Change, FdmsProblem, IdempotencyKey, NewReceipt, NewReceiptKind, OpenedDay,
    ReceiptState, SavedReceipt,
};
pub use sending::{Closing, Sent};
pub use software_key::{KeyFileError, SoftwareKey};
pub use storage::{DayState, StorageError};
pub use tela_fiscal_core as core;
