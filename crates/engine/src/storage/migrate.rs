//! What every database's migrations have in common.

use sha2::{Digest, Sha256};

use crate::error::OpenError;
use crate::receipt::hex;

/// One numbered change to Tela's tables. Never edit one that was released.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Migration {
    pub(crate) sql: &'static str,
}

impl Migration {
    pub(crate) fn checksum(&self) -> String {
        hex(&Sha256::digest(self.sql))
    }
}

/// Compares the migrations that have run, in order, with the ones this build
/// has. Returns those still to run, with their numbers.
pub(crate) fn pending<'a>(
    known: &'a [Migration],
    done: &[(u32, String)],
) -> Result<Vec<(u32, &'a Migration)>, OpenError> {
    let too_new = || OpenError::TooNew {
        found: done.last().map_or(0, |(version, _)| *version),
        known: u32::try_from(known.len()).unwrap_or(u32::MAX),
    };
    let mut numbered = (1..).zip(known);
    for (version, checksum) in done {
        let (expected, migration) = numbered.next().ok_or_else(too_new)?;
        if *version != expected || *checksum != migration.checksum() {
            return Err(OpenError::MigrationChanged(expected));
        }
    }
    Ok(numbered.collect())
}
