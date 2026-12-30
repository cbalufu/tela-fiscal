//! Registering a device with FDMS, and renewing its certificate (§4.1 to §4.3).

use core::fmt;
use core::str::FromStr;

use serde::{Deserialize, Serialize};
use tela_fiscal_core::{DeviceId, InvalidValue, Signer};
use zeroize::Zeroizing;

use super::certificate::{self, DeviceCertificate};
use super::{Http, Registration, Server, tls};
use crate::device::Device;
use crate::engine::Engine;
use crate::error::EngineError;
use crate::fdms::{self, Fdms, FdmsAnswer, FdmsRequest};

/// The one-time key that ZIMRA gives for registering a device. It is wiped from
/// memory when dropped, and never shown in errors or debug output.
pub struct ActivationKey(Zeroizing<String>);

impl FromStr for ActivationKey {
    type Err = InvalidValue;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        if s.len() == 8 && s.bytes().all(|byte| byte.is_ascii_graphic()) {
            Ok(Self(Zeroizing::new(s.to_owned())))
        } else {
            Err(InvalidValue {
                what: "activation key",
                expected: "8 characters",
            })
        }
    }
}

impl fmt::Debug for ActivationKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ActivationKey(hidden)")
    }
}

/// Who a device belongs to, according to FDMS. Show it before registering.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Taxpayer {
    /// The registered name.
    #[serde(rename = "taxPayerName")]
    pub name: String,
    /// The taxpayer number.
    #[serde(rename = "taxPayerTIN")]
    pub tin: String,
    /// The branch that the device is for.
    #[serde(rename = "deviceBranchName")]
    pub branch: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct VerifyRequest<'a> {
    activation_key: &'a str,
    device_serial_no: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RegisterRequest<'a> {
    certificate_request: &'a str,
    activation_key: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RenewRequest<'a> {
    certificate_request: &'a str,
}

#[derive(Deserialize)]
struct CertificateAnswer {
    certificate: String,
}

/// The part of FDMS that works without a certificate, for one device.
pub struct Registrar {
    registration: Registration,
    http: Http,
}

impl Registrar {
    /// Prepares a connection. Nothing is sent yet.
    pub fn new(registration: Registration) -> Result<Self, EngineError> {
        let server = registration.environment.into();
        Self::to_server(&server, registration)
    }

    /// The same, to a server other than ZIMRA's.
    pub fn to_server(server: &Server, registration: Registration) -> Result<Self, EngineError> {
        let tls = tls::without_certificate(&server.roots)?;
        Ok(Self {
            http: Http::new(server, &registration.model, tls),
            registration,
        })
    }

    /// Asks who the device belongs to. This doesn't use up the activation key,
    /// so it is also a safe way to check the key and the serial number.
    pub fn taxpayer(&self, key: &ActivationKey) -> Result<Taxpayer, EngineError> {
        const OPERATION: &str = "VerifyTaxpayerInformation";
        let answer = self.call(
            OPERATION,
            &VerifyRequest {
                activation_key: &key.0,
                device_serial_no: self.registration.serial_no.as_str(),
            },
        )?;
        serde_json::from_str(&answer).map_err(|_| EngineError::UnreadableAnswer(OPERATION))
    }

    fn call(&self, operation: &'static str, body: &impl Serialize) -> Result<String, EngineError> {
        let body = to_json(body)?;
        let path = format!("/Public/v1/{}/{operation}", self.registration.device);
        let request = FdmsRequest {
            device: self.registration.device,
            operation,
            body: Some(&body),
        };
        Ok(fdms::call(
            &Public {
                http: &self.http,
                path,
            },
            &request,
        )??)
    }
}

/// The same calls under another path.
struct Public<'a> {
    http: &'a Http,
    path: String,
}

impl Fdms for Public<'_> {
    fn call(&self, request: &FdmsRequest<'_>) -> Result<FdmsAnswer, String> {
        self.http.send(&self.path, request.body, super::TIMEOUT)
    }
}

impl Engine {
    /// Registers a device, and saves the certificate that FDMS issues.
    ///
    /// **Keep the signer's key safe before calling this.** It uses up the
    /// activation key, and FDMS ties the device to the signer's key. After an
    /// error, call it again with the same signer. If FDMS then says that the
    /// activation key is wrong (`DEV02`), it did register the device but the
    /// answer was lost, and the activation has to be reset in ZIMRA's portal.
    pub fn register(
        &self,
        registrar: &Registrar,
        key: &ActivationKey,
        signer: &dyn Signer,
    ) -> Result<DeviceCertificate, EngineError> {
        let registration = &registrar.registration;
        // Saved first, which also shows that the certificate can be saved.
        self.save_registration(registration)?;
        let request = certificate::request(registration.device, &registration.serial_no, signer)?;
        let answer = registrar.call(
            "RegisterDevice",
            &RegisterRequest {
                certificate_request: &request,
                activation_key: &key.0,
            },
        )?;
        self.keep_certificate(registration.device, signer, "RegisterDevice", &answer)
    }

    /// Renews the certificate, with the same key. Start 30 days before it
    /// expires ([`DeviceCertificate::renew_from`]), when no fiscal day is open.
    ///
    /// FDMS accepts only its latest certificate, so make a new connection with
    /// the one returned here, then call [`Device::refresh_config`].
    pub fn renew_certificate(
        &self,
        device: &Device,
        fdms: &dyn Fdms,
    ) -> Result<DeviceCertificate, EngineError> {
        const OPERATION: &str = "IssueCertificate";
        let registration = self
            .registration(device.id)?
            .ok_or(EngineError::NotRegistered(device.id))?;
        let signer = device.signer.as_ref();
        let request = certificate::request(device.id, &registration.serial_no, signer)?;
        let body = to_json(&RenewRequest {
            certificate_request: &request,
        })?;
        let request = FdmsRequest {
            device: device.id,
            operation: OPERATION,
            body: Some(&body),
        };
        let answer = fdms::call(fdms, &request)??;
        self.keep_certificate(device.id, signer, OPERATION, &answer)
    }

    fn keep_certificate(
        &self,
        device: DeviceId,
        signer: &dyn Signer,
        operation: &'static str,
        answer: &str,
    ) -> Result<DeviceCertificate, EngineError> {
        let answer: CertificateAnswer =
            serde_json::from_str(answer).map_err(|_| EngineError::UnreadableAnswer(operation))?;
        let certificate = DeviceCertificate::from_pem(&answer.certificate)?;
        certificate.check(device, signer)?;
        self.shared
            .transact(|tx| Ok(tx.add_certificate(device, certificate.as_pem())?))?;
        Ok(certificate)
    }
}

/// The body can hold an activation key, so it is wiped too.
fn to_json(body: &impl Serialize) -> Result<Zeroizing<String>, EngineError> {
    serde_json::to_string(body)
        .map(Zeroizing::new)
        .map_err(|error| EngineError::NoAnswer(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_activation_key_is_checked_and_hidden() -> Result<(), InvalidValue> {
        let key: ActivationKey = " 12AXC178\n".parse()?;
        assert_eq!(key.0.as_str(), "12AXC178");
        assert!(!format!("{key:?}").contains("12AXC178"));
        for bad in ["", "1234567", "123456789", "1234 678"] {
            let error = bad.parse::<ActivationKey>().err().map(|e| e.to_string());
            assert!(error.is_some_and(|error| bad.is_empty() || !error.contains(bad)));
        }
        Ok(())
    }
}
