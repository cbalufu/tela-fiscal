//! Tela's engine: it numbers, signs and saves receipts for a fiscal device.
//!
//! A receipt is saved, together with its number, before anyone is told about
//! it. After a crash or a power cut, either all of it is there or none of it.
//!
//! Messages wait in a queue until [`Device::send_next`] has FDMS's answer. The
//! app supplies the connection, as an [`Fdms`].
//!
//! Not affiliated with or endorsed by ZIMRA.

mod clock;
mod config;
mod device;
mod engine;
mod error;
mod fdms;
mod receipt;
mod sending;
mod storage;
#[cfg(test)]
mod tests;
mod wire;

pub use clock::{Clock, SystemClock};
pub use config::{ConfigError, DeviceConfig};
pub use device::Device;
pub use engine::{Engine, LastNumbers};
pub use error::{EngineError, OpenError};
pub use fdms::{Fdms, FdmsAnswer, FdmsRequest};
pub use receipt::{
    Acknowledgement, Change, FdmsProblem, IdempotencyKey, NewReceipt, NewReceiptKind, OpenedDay,
    ReceiptState, SavedReceipt,
};
pub use sending::{Closing, Sent};
pub use storage::StorageError;
pub use tela_fiscal_core as core;
