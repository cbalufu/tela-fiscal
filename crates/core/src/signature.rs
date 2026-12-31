//! Device signatures.

use core::fmt;
use core::str::FromStr;

use base64::{Engine, engine::general_purpose::STANDARD};
use p256::ecdsa::signature::{SignatureEncoding, hazmat::PrehashVerifier};
use p256::ecdsa::{Signature, VerifyingKey};
use p256::pkcs8::DecodePublicKey;
use rsa::pkcs1v15;
use rsa::traits::PublicKeyParts;
use sha2::Sha256;

use crate::types::{FiscalHash, InvalidValue};

/// The kind of key a device signs with.
///
/// These are the two that ZIMRA accepts (§4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAlgorithm {
    /// ECDSA on P-256 with SHA-256, which ZIMRA lists first.
    EcdsaP256,
    /// RSA with a 2048-bit key and SHA-256, using PKCS#1 v1.5 padding.
    Rsa2048,
}

impl fmt::Display for KeyAlgorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::EcdsaP256 => "P-256",
            Self::Rsa2048 => "2048-bit RSA",
        })
    }
}

/// Where a private key lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyProtection {
    /// In a chip that never gives it up.
    Hardware,
    /// Where software could read it, such as an encrypted file.
    Software,
}

/// Why a signature could not be made. Messages must never contain key material.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SignError {
    /// The key store refused or failed.
    #[error("the key store could not sign: {0}")]
    KeyStore(String),
    /// Bytes that are not a signature in the stated encoding.
    #[error("the signer returned bytes that are not a signature of the stated kind")]
    Malformed,
    /// The public key could not be read, or is not the kind the signer states.
    #[error("the signer's public key is not a {0} key")]
    BadPublicKey(KeyAlgorithm),
    /// The signature is of a different kind from the key.
    #[error("the signer holds a {0} key but returned another kind of signature")]
    WrongAlgorithm(KeyAlgorithm),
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
    /// Key stores disagree on how to encode ECDSA, so the implementation names
    /// the encoding by choosing [`EcdsaSignature::from_der`] or
    /// [`EcdsaSignature::from_raw`]. RSA has one encoding,
    /// [`RsaSignature::from_bytes`].
    fn sign_digest(&self, digest: &[u8; 32]) -> Result<Signed, SignError>;

    /// Where the key lives.
    fn protection(&self) -> KeyProtection;
}

/// Signs a receipt or fiscal day, and encodes the signature for FDMS.
///
/// A bad signature is a Red receipt that blocks closing the day, so it has to
/// be caught here, before the receipt takes a number.
pub fn sign(signer: &dyn Signer, hash: &FiscalHash) -> Result<DeviceSignature, SignError> {
    Ok(match sign_checked(signer, hash.as_bytes())? {
        Signed::EcdsaP256(signature) => signature.to_device_signature(),
        Signed::Rsa2048(signature) => signature.to_device_signature(),
    })
}

/// Signs a SHA-256 digest, then checks the result against the signer's own
/// public key.
pub fn sign_checked(signer: &dyn Signer, digest: &[u8; 32]) -> Result<Signed, SignError> {
    let algorithm = signer.algorithm();
    let key = signer.public_key_der()?;
    let bad_key = SignError::BadPublicKey(algorithm);
    let signed = signer.sign_digest(digest)?;
    let verified = match (algorithm, &signed) {
        (KeyAlgorithm::EcdsaP256, Signed::EcdsaP256(signature)) => {
            VerifyingKey::from_public_key_der(&key)
                .map_err(|_| bad_key)?
                .verify_prehash(digest, &signature.0)
        }
        (KeyAlgorithm::Rsa2048, Signed::Rsa2048(signature)) => {
            let key = rsa::PublicKey::from_public_key_der(&key)
                .ok()
                .filter(|key| key.n().bit_width() == RSA_BITS)
                .ok_or(bad_key)?;
            pkcs1v15::VerifyingKey::<Sha256>::new(key).verify_prehash(digest, &signature.0)
        }
        (KeyAlgorithm::EcdsaP256, Signed::Rsa2048(_))
        | (KeyAlgorithm::Rsa2048, Signed::EcdsaP256(_)) => {
            return Err(SignError::WrongAlgorithm(algorithm));
        }
    };
    verified
        .map(|()| signed)
        .map_err(|_| SignError::DoesNotVerify)
}

/// The only RSA key size ZIMRA accepts.
const RSA_BITS: u32 = 2048;
/// An RSA signature is as long as its key.
const RSA_BYTES: usize = 256;

/// What a signer returns, before it is encoded for FDMS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signed {
    /// From a P-256 key.
    EcdsaP256(EcdsaSignature),
    /// From a 2048-bit RSA key.
    Rsa2048(RsaSignature),
}

/// An RSA 2048 signature with PKCS#1 v1.5 padding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RsaSignature(pkcs1v15::Signature);

impl RsaSignature {
    /// Reads the 256 bytes that every key store returns.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, SignError> {
        if bytes.len() != RSA_BYTES {
            return Err(SignError::Malformed);
        }
        pkcs1v15::Signature::try_from(bytes)
            .map(Self)
            .map_err(|_| SignError::Malformed)
    }

    /// The 256 bytes, which certificates and TLS use as they are.
    pub fn to_bytes(&self) -> Vec<u8> {
        self.0.to_vec()
    }

    /// The bytes to send to FDMS.
    pub fn to_device_signature(&self) -> DeviceSignature {
        DeviceSignature(self.to_bytes())
    }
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
