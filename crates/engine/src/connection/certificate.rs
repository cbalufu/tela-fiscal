//! Asking for a device certificate, and checking the one that comes back (§4.2).

use der::asn1::{BitString, ObjectIdentifier, SetOfVec, Utf8StringRef};
use der::pem::LineEnding;
use der::{Any, Decode, Encode, EncodePem};
use sha2::{Digest, Sha256};
use tela_fiscal_core::{
    DeviceId, KeyAlgorithm, LocalDateTime, SerialNo, SignError, Signed, Signer, sign_checked,
};
use x509_cert::Certificate;
use x509_cert::attr::AttributeTypeAndValue;
use x509_cert::name::{Name, RdnSequence, RelativeDistinguishedName};
use x509_cert::request::{CertReq, CertReqInfo, Version};
use x509_cert::spki::{AlgorithmIdentifierOwned, SubjectPublicKeyInfoOwned};

const COMMON_NAME: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.5.4.3");
const ECDSA_WITH_SHA256: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.4.3.2");
const RSA_WITH_SHA256: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.11");

/// §4.3 recommends renewing a month before the end.
const RENEW_BEFORE_SECONDS: i64 = 30 * 24 * 60 * 60;

/// A certificate that can't be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum CertificateError {
    /// It isn't an X.509 certificate in PEM.
    #[error("the device certificate can't be read")]
    Unreadable,
    /// It was made for another key.
    #[error("the device certificate is for another key")]
    WrongKey,
    /// It was made for another device.
    #[error("the device certificate is for another device")]
    WrongDevice,
}

/// The name ZIMRA gives a device. A device made for another supplier can have
/// another start than `ZIMRA`, but §4.2 only knows this one.
fn device_name(device: DeviceId, serial_no: &SerialNo) -> String {
    format!("ZIMRA-{}{}", serial_no.as_str(), name_end(device))
}

fn name_end(device: DeviceId) -> String {
    format!("-{:010}", device.get())
}

/// A certificate signing request, in PEM.
pub(super) fn request(
    device: DeviceId,
    serial_no: &SerialNo,
    signer: &dyn Signer,
) -> Result<String, SignError> {
    let bad_key = SignError::BadPublicKey(signer.algorithm());
    let key =
        SubjectPublicKeyInfoOwned::from_der(&signer.public_key_der()?).map_err(|_| bad_key)?;
    let encoded = || -> der::Result<(CertReqInfo, Vec<u8>)> {
        // Only the name: the other fields are optional, and a mistake in one
        // means that the request is refused.
        let name = device_name(device, serial_no);
        let name = AttributeTypeAndValue {
            oid: COMMON_NAME,
            value: Any::encode_from(&Utf8StringRef::new(&name)?)?,
        };
        let name = RelativeDistinguishedName::from(SetOfVec::try_from(vec![name])?);
        let info = CertReqInfo {
            version: Version::V1,
            subject: Name::from_der(&RdnSequence::from(vec![name]).to_der()?)?,
            public_key: key,
            attributes: SetOfVec::new(),
        };
        let bytes = info.to_der()?;
        Ok((info, bytes))
    };
    let (info, bytes) = encoded().map_err(|_| SignError::Malformed)?;
    // Certificates always use DER, whatever FDMS wants for receipts.
    let (algorithm, signature) = match sign_checked(signer, &Sha256::digest(&bytes).into())? {
        Signed::EcdsaP256(signature) => (
            AlgorithmIdentifierOwned {
                oid: ECDSA_WITH_SHA256,
                parameters: None,
            },
            signature.to_der(),
        ),
        Signed::Rsa2048(signature) => (
            AlgorithmIdentifierOwned {
                oid: RSA_WITH_SHA256,
                parameters: Some(Any::null()),
            },
            signature.to_bytes(),
        ),
    };
    BitString::from_bytes(&signature)
        .and_then(|signature| {
            CertReq {
                info,
                algorithm,
                signature,
            }
            .to_pem(LineEnding::LF)
        })
        .map_err(|_| SignError::Malformed)
}

/// A certificate that FDMS issued to a device. It holds nothing secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceCertificate {
    pem: String,
    /// The device's own first, then any that FDMS sent with it.
    pub(super) chain: Vec<Vec<u8>>,
    name: String,
    key: Vec<u8>,
    valid_till: LocalDateTime,
    renew_from: LocalDateTime,
}

impl DeviceCertificate {
    /// Reads the PEM that FDMS sent.
    pub fn from_pem(pem: &str) -> Result<Self, CertificateError> {
        let unreadable = CertificateError::Unreadable;
        let certificates =
            Certificate::load_pem_chain(pem.trim().as_bytes()).map_err(|_| unreadable)?;
        let own = certificates.first().ok_or(unreadable)?.tbs_certificate();
        let expires = own.validity().not_after.to_unix_duration().as_secs();
        let expires = i64::try_from(expires).map_err(|_| unreadable)?;
        let time = |seconds| LocalDateTime::in_zimbabwe(seconds).ok_or(unreadable);
        Ok(Self {
            pem: pem.to_owned(),
            chain: certificates
                .iter()
                .map(Encode::to_der)
                .collect::<der::Result<_>>()
                .map_err(|_| unreadable)?,
            name: own
                .subject()
                .common_name()
                .ok()
                .flatten()
                .ok_or(unreadable)?
                .value()
                .to_string(),
            key: own
                .subject_public_key_info()
                .to_der()
                .map_err(|_| unreadable)?,
            valid_till: time(expires)?,
            renew_from: time(expires.saturating_sub(RENEW_BEFORE_SECONDS))?,
        })
    }

    /// Whether it is for this device and this key.
    pub(crate) fn check(
        &self,
        device: DeviceId,
        signer: &dyn Signer,
    ) -> Result<(), crate::EngineError> {
        if !self.name.ends_with(&name_end(device)) {
            return Err(CertificateError::WrongDevice.into());
        }
        // Compared after reading both, since one key can be written two ways.
        let bad_key = SignError::BadPublicKey(signer.algorithm());
        let key = SubjectPublicKeyInfoOwned::from_der(&signer.public_key_der()?);
        if key.and_then(|key| key.to_der()).map_err(|_| bad_key)? != self.key {
            return Err(CertificateError::WrongKey.into());
        }
        Ok(())
    }

    /// The certificate as FDMS sent it.
    pub fn as_pem(&self) -> &str {
        &self.pem
    }

    /// The name FDMS gave the device.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The last moment it works.
    pub const fn valid_till(&self) -> LocalDateTime {
        self.valid_till
    }

    /// When to start renewing it, 30 days before the end.
    pub const fn renew_from(&self) -> LocalDateTime {
        self.renew_from
    }
}

/// The TLS version that a kind of key can be used with.
pub(super) const fn needs_tls12(algorithm: KeyAlgorithm) -> bool {
    match algorithm {
        KeyAlgorithm::EcdsaP256 => false,
        // TLS 1.3 wants RSA signatures with PSS padding. FDMS wants the older
        // padding on receipts, so that is what a signer makes.
        KeyAlgorithm::Rsa2048 => true,
    }
}
