//! What Tela does with devices when an app asks: registering, opening and closing
//! days, issuing receipts, and sending them in the background.
//!
//! `tela serve` puts HTTP in front of this. An app on a phone calls it directly.
//! Both speak the language of `openapi.json`, so there is one set of rules.
//!
//! Not affiliated with or endorsed by ZIMRA.

mod json;
mod problem;
mod service;
pub mod setup;

pub use json::new_receipt;
pub use problem::{ApiError, Code};
pub use service::{Answer, Call, Keys, Log, Result, Service, Settings, addresses};
