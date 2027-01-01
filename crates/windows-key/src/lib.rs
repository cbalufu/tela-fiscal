//! Device keys that Windows keeps, above all in the computer's security chip
//! (TPM), which never gives them out.
//!
//! On other systems this crate is empty.
#![cfg(windows)]

#[allow(unsafe_code)]
mod cng;
mod key;
#[cfg(test)]
mod tests;

pub use key::{Store, WindowsKey, WindowsKeyError};
