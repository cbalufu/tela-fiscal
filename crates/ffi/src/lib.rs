//! Tela for Android.
//!
//! So far this holds only the check for milestone 2 in DESIGN.md: a phone signs
//! the same made-up receipt as a computer, without a connection, with a key in the
//! phone's own key store. The bindings that an app would use are part of milestone 6.
//!
//! Not affiliated with or endorsed by ZIMRA.

#[allow(unsafe_code)]
mod android;
mod check;
mod keystore;

pub use check::{CheckError, run};
