//! Tela's engine: it numbers, signs and saves receipts for a fiscal device.
//!
//! A receipt is saved, together with its number, before anyone is told about
//! it. After a crash or a power cut, either all of it is there or none of it.
//!
//! Sending to FDMS is not built yet. Receipts wait in the queue.
//!
//! Not affiliated with or endorsed by ZIMRA.

mod clock;
mod config;
mod device;
mod engine;
mod error;
mod receipt;
mod storage;
#[cfg(test)]
mod tests;
mod wire;

pub use clock::{Clock, SystemClock};
pub use config::{ConfigError, DeviceConfig};
pub use device::Device;
pub use engine::{Engine, LastNumbers};
pub use error::{EngineError, OpenError};
pub use receipt::{
    Change, IdempotencyKey, NewReceipt, NewReceiptKind, OpenedDay, ReceiptState, SavedReceipt,
};
pub use storage::StorageError;
pub use tela_fiscal_core as core;
