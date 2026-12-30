//! Tela for Android.
//!
//! So far this holds only the check for milestone 2 in DESIGN.md: a phone signs
//! the same made-up receipt as a computer, without a connection. The bindings
//! that an app would use come with milestone 6.
//!
//! Not affiliated with or endorsed by ZIMRA.

#[allow(unsafe_code)]
mod android;
mod check;

pub use check::{CheckError, run};
