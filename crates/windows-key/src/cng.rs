//! The few calls to Windows' key storage (CNG) that Tela needs.
//!
//! Each `unsafe` block passes pointers to memory that outlives the call,
//! together with its real size.

use core::ptr::{null, null_mut};
use std::io;

use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_ECCPUBLIC_BLOB, MS_KEY_STORAGE_PROVIDER, MS_PLATFORM_CRYPTO_PROVIDER,
    NCRYPT_ECDSA_P256_ALGORITHM, NCRYPT_IMPL_HARDWARE_FLAG, NCRYPT_IMPL_TYPE_PROPERTY,
    NCRYPT_SILENT_FLAG, NCryptCreatePersistedKey, NCryptDeleteKey, NCryptExportKey,
    NCryptFinalizeKey, NCryptFreeObject, NCryptGetProperty, NCryptOpenKey,
    NCryptOpenStorageProvider, NCryptSignHash,
};
use windows_sys::core::{HRESULT, PCWSTR};

use crate::key::Store;

/// A `BCRYPT_ECCKEY_BLOB` for P-256: two numbers of 4 bytes, then X and Y.
pub(crate) const PUBLIC_BLOB: usize = 72;

/// Windows' own explanation of a failed call.
fn checked(result: HRESULT) -> io::Result<()> {
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(result))
    }
}

/// Text as Windows wants it, with a zero at the end.
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// A size that Windows takes. All of Tela's are far below the limit.
fn size(bytes: &[u8]) -> u32 {
    u32::try_from(bytes.len()).unwrap_or(u32::MAX)
}

/// Given back to Windows when it is dropped.
struct Handle(usize);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle came from Windows and nothing else frees it. There
        // is nothing to do if that fails.
        let _ = unsafe { NCryptFreeObject(self.0) };
    }
}

/// One of Windows' key stores.
pub(crate) struct Provider(Handle);

impl Provider {
    pub(crate) fn open(store: Store) -> io::Result<Self> {
        let name = match store {
            Store::Tpm => MS_PLATFORM_CRYPTO_PROVIDER,
            Store::Software => MS_KEY_STORAGE_PROVIDER,
        };
        let mut handle = 0;
        // SAFETY: see the top of this file. The name is a constant that ends in
        // a zero.
        checked(unsafe { NCryptOpenStorageProvider(&mut handle, name, 0) })?;
        Ok(Self(Handle(handle)))
    }

    /// Whether Windows says that its keys are in hardware.
    pub(crate) fn is_hardware(&self) -> io::Result<bool> {
        let mut value = [0; 4];
        let mut length = 0;
        // SAFETY: see the top of this file.
        checked(unsafe {
            NCryptGetProperty(
                self.0.0,
                NCRYPT_IMPL_TYPE_PROPERTY,
                value.as_mut_ptr(),
                size(&value),
                &mut length,
                0,
            )
        })?;
        Ok(u32::from_le_bytes(value) & NCRYPT_IMPL_HARDWARE_FLAG != 0)
    }

    /// Makes a P-256 key for the current Windows user. Windows refuses a name
    /// that is taken. Its private half can't be exported, which is the default.
    pub(crate) fn create(self, name: &str) -> io::Result<Key> {
        let name = wide(name);
        let mut handle = 0;
        // SAFETY: see the top of this file. The name ends in a zero.
        checked(unsafe {
            NCryptCreatePersistedKey(
                self.0.0,
                &mut handle,
                NCRYPT_ECDSA_P256_ALGORITHM,
                name.as_ptr(),
                0,
                0,
            )
        })?;
        let key = Key {
            handle: Handle(handle),
            _provider: self,
        };
        // SAFETY: the handle is a key that was not finished yet.
        checked(unsafe { NCryptFinalizeKey(key.handle.0, NCRYPT_SILENT_FLAG) })?;
        Ok(key)
    }

    pub(crate) fn find(self, name: &str) -> io::Result<Key> {
        let name = wide(name);
        let mut handle = 0;
        // SAFETY: see the top of this file. The name ends in a zero.
        checked(unsafe {
            NCryptOpenKey(self.0.0, &mut handle, name.as_ptr(), 0, NCRYPT_SILENT_FLAG)
        })?;
        Ok(Key {
            handle: Handle(handle),
            _provider: self,
        })
    }
}

/// A key in a store. The fields are dropped in this order, and the key has to go
/// before its store.
pub(crate) struct Key {
    handle: Handle,
    _provider: Provider,
}

impl Key {
    pub(crate) fn public_blob(&self) -> io::Result<Vec<u8>> {
        self.export(BCRYPT_ECCPUBLIC_BLOB)
    }

    /// Windows decides what may be exported.
    pub(crate) fn export(&self, kind: PCWSTR) -> io::Result<Vec<u8>> {
        // Room for the private half too, so that only Windows can refuse it.
        let mut blob = vec![0; PUBLIC_BLOB.saturating_mul(2)];
        let mut length = 0;
        // SAFETY: see the top of this file. The kind is a constant that ends in
        // a zero.
        checked(unsafe {
            NCryptExportKey(
                self.handle.0,
                0,
                kind,
                null(),
                blob.as_mut_ptr(),
                size(&blob),
                &mut length,
                NCRYPT_SILENT_FLAG,
            )
        })?;
        blob.truncate(length as usize);
        Ok(blob)
    }

    /// Signs 32 bytes that are hashed already. Returns `r || s`.
    pub(crate) fn sign(&self, digest: &[u8; 32]) -> io::Result<Vec<u8>> {
        let mut signature = vec![0; 64];
        let mut length = 0;
        // SAFETY: see the top of this file. ECDSA has no padding to describe.
        checked(unsafe {
            NCryptSignHash(
                self.handle.0,
                null_mut(),
                digest.as_ptr(),
                size(digest),
                signature.as_mut_ptr(),
                size(&signature),
                &mut length,
                NCRYPT_SILENT_FLAG,
            )
        })?;
        signature.truncate(length as usize);
        Ok(signature)
    }

    /// Deletes the key for good.
    pub(crate) fn delete(self) -> io::Result<()> {
        // SAFETY: the handle is a finished key.
        checked(unsafe { NCryptDeleteKey(self.handle.0, NCRYPT_SILENT_FLAG) })?;
        // Deleting it freed the handle too. The store still has to be closed.
        let Self { handle, _provider } = self;
        core::mem::forget(handle);
        Ok(())
    }
}
