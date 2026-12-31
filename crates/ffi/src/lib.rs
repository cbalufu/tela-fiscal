//! Tela for Android: the same service that `tela serve` runs, inside an app.
//!
//! `android/tela` is the Kotlin library that apps use. It makes the calls of
//! `openapi.json`, without HTTP. `android/check` is a small app that only signs a
//! made-up receipt, to compare a phone with a computer.
//!
//! Not affiliated with or endorsed by ZIMRA.

#[allow(unsafe_code)]
mod android;
mod check;
mod host;
mod keystore;
mod library;

pub use check::{CheckError, run};
