//! A key that signs for a device.

use std::io;
use std::sync::{Mutex, PoisonError};

use p256::PublicKey;
use p256::pkcs8::EncodePublicKey;
use tela_fiscal_core::{
    EcdsaSignature, KeyAlgorithm, KeyProtection, SignError, Signed, Signer, sign_checked,
};
use windows_sys::Win32::Foundation::{NTE_BAD_KEYSET, NTE_NOT_FOUND};
use windows_sys::Win32::Security::Cryptography::BCRYPT_ECDSA_PUBLIC_P256_MAGIC;

use crate::cng::{Key, PUBLIC_BLOB, Provider};

/// Where Windows keeps a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Store {
    /// In the computer's security chip.
    Tpm,
    /// In a file that Windows encrypts for the user. Tela only uses this to test
    /// the same calls on machines without a chip.
    Software,
}

/// Why a key could not be made or opened.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum WindowsKeyError {
    /// The store itself doesn't work.
    #[error("Windows can't use this computer's security chip (TPM): {0}")]
    NoStore(io::Error),
    /// There is no such key for this user on this computer.
    #[error(
        "the signing key isn't in this computer's security chip, or belongs to another Windows user"
    )]
    Missing,
    /// Windows refused something else.
    #[error("the security chip's key can't be used: {0}")]
    Refused(#[from] io::Error),
    /// The key doesn't sign as it should.
    #[error(transparent)]
    Sign(#[from] SignError),
}

/// A P-256 key that Windows signs with and never gives out. It belongs to one
/// Windows user on one computer.
pub struct WindowsKey {
    /// Used by one thread at a time, as the chip works anyway.
    key: Mutex<Key>,
    public_key: Vec<u8>,
    protection: KeyProtection,
}

impl WindowsKey {
    /// Makes a key under a new name, and tries it out. It never replaces a key.
    pub fn create(store: Store, name: &str) -> Result<Self, WindowsKeyError> {
        let (provider, protection) = open_store(store)?;
        let key = Self::new(provider.create(name)?, protection);
        // So that a key that can't sign doesn't cost an activation key.
        key.and_then(|key| match sign_checked(&key, &[7; 32]) {
            Ok(_) => Ok(key),
            Err(error) => {
                // What matters is why it can't sign. What stays behind is unused.
                let _ = key.delete();
                Err(error.into())
            }
        })
    }

    /// Opens a key that was made before.
    pub fn open(store: Store, name: &str) -> Result<Self, WindowsKeyError> {
        let (provider, protection) = open_store(store)?;
        let key = provider
            .find(name)
            .map_err(|error| match error.raw_os_error() {
                Some(NTE_BAD_KEYSET | NTE_NOT_FOUND) => WindowsKeyError::Missing,
                _ => error.into(),
            })?;
        Self::new(key, protection)
    }

    fn new(key: Key, protection: KeyProtection) -> Result<Self, WindowsKeyError> {
        Ok(Self {
            public_key: public_key_der(&key.public_blob()?)
                .ok_or(SignError::BadPublicKey(KeyAlgorithm::EcdsaP256))?,
            key: Mutex::new(key),
            protection,
        })
    }

    /// Deletes the key for good. Nothing can sign for its device any more.
    pub fn delete(self) -> Result<(), WindowsKeyError> {
        let key = self
            .key
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner);
        Ok(key.delete()?)
    }

    #[cfg(test)]
    pub(crate) fn export(&self, kind: windows_sys::core::PCWSTR) -> io::Result<Vec<u8>> {
        let key = self.key.lock().unwrap_or_else(PoisonError::into_inner);
        key.export(kind)
    }
}

fn open_store(store: Store) -> Result<(Provider, KeyProtection), WindowsKeyError> {
    let provider = Provider::open(store).map_err(WindowsKeyError::NoStore)?;
    let protection = if provider.is_hardware()? {
        KeyProtection::Hardware
    } else {
        KeyProtection::Software
    };
    Ok((provider, protection))
}

/// Turns what Windows exports into the form that everything else uses.
fn public_key_der(blob: &[u8]) -> Option<Vec<u8>> {
    let (kind, rest) = blob.split_first_chunk::<4>()?;
    let (length, point) = rest.split_first_chunk::<4>()?;
    if blob.len() != PUBLIC_BLOB
        || u32::from_le_bytes(*kind) != BCRYPT_ECDSA_PUBLIC_P256_MAGIC
        || u32::from_le_bytes(*length) != 32
    {
        return None;
    }
    // 4 says that X and Y follow in full.
    let key = PublicKey::from_sec1_bytes(&[&[4], point].concat()).ok()?;
    Some(key.to_public_key_der().ok()?.as_bytes().to_vec())
}

impl core::fmt::Debug for WindowsKey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "WindowsKey({:?})", self.protection)
    }
}

impl Signer for WindowsKey {
    fn algorithm(&self) -> KeyAlgorithm {
        KeyAlgorithm::EcdsaP256
    }

    fn public_key_der(&self) -> Result<Vec<u8>, SignError> {
        Ok(self.public_key.clone())
    }

    fn sign_digest(&self, digest: &[u8; 32]) -> Result<Signed, SignError> {
        let key = self.key.lock().unwrap_or_else(PoisonError::into_inner);
        let signature = key
            .sign(digest)
            .map_err(|error| SignError::KeyStore(error.to_string()))?;
        EcdsaSignature::from_raw(&signature).map(Signed::EcdsaP256)
    }

    fn protection(&self) -> KeyProtection {
        self.protection
    }
}
