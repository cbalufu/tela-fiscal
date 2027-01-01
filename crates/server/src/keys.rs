//! Where a device's signing key is: in an encrypted file, or in the computer's
//! security chip (TPM).
//!
//! Each device has one `device-<number>.key` in Tela's folder either way. For a
//! key in the chip, it only says what the key is called there.

use std::error::Error;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tela_fiscal_engine::SoftwareKey;
use tela_fiscal_engine::core::{DeviceId, Signer};
use zeroize::Zeroizing;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// How a file starts if the key itself is in the chip.
const IN_TPM: &str = "Tela key in this computer's TPM: ";

/// Where a key is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyStore {
    File,
    Tpm,
}

impl KeyStore {
    /// Reads the `--key-store` option.
    pub(crate) fn parse(text: &str) -> Result<Self> {
        match text {
            "file" => Ok(Self::File),
            "tpm" if cfg!(windows) => Ok(Self::Tpm),
            "tpm" => Err("Tela can only keep keys in a TPM on Windows so far".into()),
            _ => Err("--key-store needs file or tpm".into()),
        }
    }

    /// Where the key of this file is, if there is a file.
    pub(crate) fn of(path: &Path) -> Result<Option<Self>> {
        match std::fs::read(path) {
            Ok(content) if content.starts_with(IN_TPM.as_bytes()) => Ok(Some(Self::Tpm)),
            Ok(_) => Ok(Some(Self::File)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("the key file could not be read: {error}").into()),
        }
    }

    /// Where the keys in a folder are. The same place can be there twice.
    pub(crate) fn all_in(folder: &Path) -> Result<Vec<Self>> {
        let mut all = Vec::new();
        for entry in std::fs::read_dir(folder)? {
            let path = entry?.path();
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if name.starts_with("device-") && name.ends_with(".key") {
                all.extend(Self::of(&path)?);
            }
        }
        Ok(all)
    }
}

pub(crate) fn key_file(folder: &Path, device: DeviceId) -> PathBuf {
    folder.join(format!("device-{device}.key"))
}

/// Opens a key, wherever it is. Only one in a file needs the passphrase.
pub(crate) fn open(
    path: &Path,
    passphrase: impl FnOnce() -> io::Result<Zeroizing<String>>,
) -> Result<Arc<dyn Signer>> {
    if KeyStore::of(path)? != Some(KeyStore::Tpm) {
        return Ok(Arc::new(SoftwareKey::open(path, &passphrase()?)?));
    }
    let content = std::fs::read_to_string(path)?;
    let name = content.strip_prefix(IN_TPM).unwrap_or_default().trim_end();
    if name.is_empty() || name.contains(char::is_control) {
        return Err("the key file is damaged: it doesn't say which key to use".into());
    }
    tpm::open(name)
}

/// Makes a key in the chip, and a file that says what it is called.
pub(crate) fn create_in_tpm(path: &Path, device: DeviceId) -> Result<Arc<dyn Signer>> {
    // Another folder can have a key for this device too, and so can this one
    // from before the device was registered again.
    let mut random = [0; 8];
    getrandom::fill(&mut random).map_err(|_| "this machine gave no random numbers")?;
    let name = format!("Tela device {device} {:016x}", u64::from_be_bytes(random));
    tpm::create(&name, || {
        crate::files::write_private(path, format!("{IN_TPM}{name}\n").as_bytes())
    })?;
    // Opened from the file, so that a device is never tied to a key that can't
    // be found again.
    open(path, || Err(io::Error::other("the key file was not saved")))
}

#[cfg(windows)]
mod tpm {
    use tela_fiscal_windows_key::{Store, WindowsKey, WindowsKeyError};

    use super::*;

    /// The tests make the same calls, but not every machine has a chip.
    const STORE: Store = if cfg!(test) {
        Store::Software
    } else {
        Store::Tpm
    };

    pub(super) fn open(name: &str) -> Result<Arc<dyn Signer>> {
        match WindowsKey::open(STORE, name) {
            Ok(key) => Ok(Arc::new(key)),
            Err(error @ WindowsKeyError::Missing) => Err(format!(
                "{error}. Use the same Windows user and computer that registered the device. If \
                 the key is lost, for example because the chip was cleared, choose Reset Device \
                 Activation in ZIMRA's portal, move the device's .key file out of Tela's folder, \
                 and register again"
            )
            .into()),
            Err(error) => Err(error.into()),
        }
    }

    /// Makes a key, and deletes it again if its name can't be saved.
    pub(super) fn create(name: &str, save: impl FnOnce() -> Result<()>) -> Result<()> {
        let key = WindowsKey::create(STORE, name)?;
        save().inspect_err(|_| {
            // Nothing uses it, so it does no harm if it stays.
            let _ = key.delete();
        })
    }
}

#[cfg(not(windows))]
mod tpm {
    use super::*;

    const ELSEWHERE: &str = "the device's signing key is in the TPM of the Windows computer that \
                             registered it, and can't be used anywhere else";

    pub(super) fn open(_: &str) -> Result<Arc<dyn Signer>> {
        Err(ELSEWHERE.into())
    }

    pub(super) fn create(_: &str, _: impl FnOnce() -> Result<()>) -> Result<()> {
        Err(ELSEWHERE.into())
    }
}
