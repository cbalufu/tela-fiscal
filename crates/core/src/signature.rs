//! Device signatures.

use core::fmt;
use core::str::FromStr;

use base64::{Engine, engine::general_purpose::STANDARD};
use p256::ecdsa::signature::hazmat::PrehashVerifier;
use p256::ecdsa::{Signature, VerifyingKey};
use p256::pkcs8::DecodePublicKey;

use crate::types::{FiscalHash, InvalidValue};

/// The kind of key a device signs with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum KeyAlgorithm {
    /// ECDSA on P-256 with SHA-256, which ZIMRA prefers.
    EcdsaP256,
}

/// Where a private key lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyProtection {
    /// In a chip that never gives it up.
    Hardware,
    /// In an encrypted file.
    Software,
}

/// Why a signature could not be made. Messages must never contain key material.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SignError {
    /// The key store refused or failed.
    #[error("the key store could not sign: {0}")]
    KeyStore(String),
    /// Bytes that are not a P-256 signature in the stated encoding.
    #[error("the signer returned bytes that are not a P-256 signature")]
    Malformed,
    /// The public key could not be read.
    #[error("the signer's public key is not a P-256 key")]
    BadPublicKey,
    /// The signature does not match its own key and hash. The usual cause is a
    /// signer that hashed the digest a second time.
    #[error("the signature does not verify; the signer may be hashing twice")]
    DoesNotVerify,
}

/// Something that can sign for a device. It never reveals its private key.
pub trait Signer: Send + Sync {
    /// The kind of key held.
    fn algorithm(&self) -> KeyAlgorithm;

    /// The public key as DER `SubjectPublicKeyInfo`.
    fn public_key_der(&self) -> Result<Vec<u8>, SignError>;

    /// Signs an existing SHA-256 digest. Implementations must not hash again.
    ///
    /// Key stores disagree on how to encode the result, so the implementation
    /// names the encoding by choosing [`EcdsaSignature::from_der`] or
    /// [`EcdsaSignature::from_raw`].
    fn sign_digest(&self, digest: &[u8; 32]) -> Result<EcdsaSignature, SignError>;

    /// Where the key lives.
    fn protection(&self) -> KeyProtection;
}

/// Signs a hash, then checks the result against the signer's own public key.
///
/// A bad signature is a Red receipt that blocks closing the day, so it has to
/// be caught here, before the receipt takes a number.
pub fn sign(signer: &dyn Signer, hash: &FiscalHash) -> Result<DeviceSignature, SignError> {
    let KeyAlgorithm::EcdsaP256 = signer.algorithm();
    let key = VerifyingKey::from_public_key_der(&signer.public_key_der()?)
        .map_err(|_| SignError::BadPublicKey)?;
    let signature = signer.sign_digest(hash.as_bytes())?;
    key.verify_prehash(hash.as_bytes(), &signature.0)
        .map_err(|_| SignError::DoesNotVerify)?;
    Ok(signature.to_device_signature())
}

/// A P-256 signature, free of any one encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EcdsaSignature(Signature);

impl EcdsaSignature {
    /// Reads ASN.1 DER, which Android and Apple key stores return.
    pub fn from_der(bytes: &[u8]) -> Result<Self, SignError> {
        Signature::from_der(bytes)
            .map(Self)
            .map_err(|_| SignError::Malformed)
    }

    /// Reads 64 bytes of `r || s`, which Windows CNG and TPMs return.
    pub fn from_raw(bytes: &[u8]) -> Result<Self, SignError> {
        Signature::from_slice(bytes)
            .map(Self)
            .map_err(|_| SignError::Malformed)
    }

    /// The signature as ASN.1 DER.
    pub fn to_der(&self) -> Vec<u8> {
        self.0.to_der().as_bytes().to_vec()
    }

    /// The signature as 64 bytes of `r || s`.
    pub fn to_raw(&self) -> [u8; 64] {
        self.0.to_bytes().into()
    }

    /// The bytes to send to FDMS.
    ///
    /// DER, on the evidence recorded under open question 1 in DESIGN.md. This
    /// is the only place that choice is made.
    pub fn to_device_signature(&self) -> DeviceSignature {
        DeviceSignature(self.to_der())
    }
}

/// A signature exactly as sent to FDMS. Written as base64.
///
/// Store it and reuse it. ECDSA can give a different signature each time, and
/// the QR code depends on these bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceSignature(Vec<u8>);

impl DeviceSignature {
    /// The bytes as sent.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

/// Reads a stored signature. FDMS allows up to 256 bytes (§5.3).
impl FromStr for DeviceSignature {
    type Err = InvalidValue;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        STANDARD
            .decode(s)
            .ok()
            .filter(|bytes| (1..=256).contains(&bytes.len()))
            .map(Self)
            .ok_or(InvalidValue {
                what: "signature",
                expected: "1 to 256 bytes as base64",
            })
    }
}

impl fmt::Display for DeviceSignature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&STANDARD.encode(&self.0))
    }
}
