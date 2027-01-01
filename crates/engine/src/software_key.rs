//! A device key kept in an encrypted file.

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::Path;

use p256::ecdsa::signature::hazmat::PrehashSigner;
use p256::ecdsa::{Signature, SigningKey};
use p256::elliptic_curve::Generate;
use p256::pkcs8::{DecodePrivateKey, EncodePrivateKey, EncodePublicKey, LineEnding};
use tela_fiscal_core::{EcdsaSignature, KeyAlgorithm, KeyProtection, SignError, Signed, Signer};

/// A shorter passphrase is too easy to guess once someone has the file.
const SHORTEST_PASSPHRASE: usize = 12;

/// Why a key file could not be made or opened.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum KeyFileError {
    /// The passphrase is too short to protect a key.
    #[error("the passphrase needs at least {SHORTEST_PASSPHRASE} characters")]
    WeakPassphrase,
    /// The passphrase is wrong, or the file is damaged. These look the same.
    #[error("the key can't be opened: the passphrase is wrong, or the file is damaged")]
    CannotOpen,
    /// No key could be made.
    #[error("a key could not be made")]
    CannotMake,
    /// The file could not be read or written.
    #[error("the key file could not be read or written: {0}")]
    File(#[from] io::Error),
}

/// A P-256 key held in memory and kept in a file, encrypted with a passphrase.
///
/// Anyone with the file and the passphrase can sign as the device. Without
/// either, the device has to be registered again.
pub struct SoftwareKey(SigningKey);

impl SoftwareKey {
    /// Makes a new key and saves it. It never replaces a file that exists, since
    /// that could be a device's only key.
    pub fn create(path: &Path, passphrase: &str) -> Result<Self, KeyFileError> {
        if passphrase.chars().count() < SHORTEST_PASSPHRASE {
            return Err(KeyFileError::WeakPassphrase);
        }
        let key = SigningKey::try_generate().map_err(|_| KeyFileError::CannotMake)?;
        let pem = key
            .to_pkcs8_encrypted_pem(passphrase, LineEnding::LF)
            .map_err(|_| KeyFileError::CannotMake)?;
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(path)?;
        file.write_all(pem.as_bytes())?;
        file.sync_all()?;
        #[cfg(unix)]
        if let Some(folder) = path.parent().filter(|path| !path.as_os_str().is_empty()) {
            std::fs::File::open(folder)?.sync_all()?;
        }
        // Read back, so that a device is never tied to a key that was not saved.
        Self::open(path, passphrase)
    }

    /// Opens a key that was saved before.
    pub fn open(path: &Path, passphrase: &str) -> Result<Self, KeyFileError> {
        let pem = std::fs::read_to_string(path)?;
        SigningKey::from_pkcs8_encrypted_pem(&pem, passphrase)
            .map(Self)
            .map_err(|_| KeyFileError::CannotOpen)
    }
}

impl core::fmt::Debug for SoftwareKey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("SoftwareKey(hidden)")
    }
}

impl Signer for SoftwareKey {
    fn algorithm(&self) -> KeyAlgorithm {
        KeyAlgorithm::EcdsaP256
    }

    fn public_key_der(&self) -> Result<Vec<u8>, SignError> {
        self.0
            .verifying_key()
            .to_public_key_der()
            .map(|der| der.as_bytes().to_vec())
            .map_err(|_| SignError::BadPublicKey(KeyAlgorithm::EcdsaP256))
    }

    fn sign_digest(&self, digest: &[u8; 32]) -> Result<Signed, SignError> {
        let signature: Signature = self
            .0
            .sign_prehash(digest)
            .map_err(|_| SignError::Malformed)?;
        EcdsaSignature::from_raw(&signature.to_bytes()).map(Signed::EcdsaP256)
    }

    fn protection(&self) -> KeyProtection {
        KeyProtection::Software
    }
}
