//! The real connection to FDMS: HTTPS, signed with the device's own key (§7).

mod certificate;
mod registration;
mod tls;

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use rustls::{ClientConfig, RootCertStore};
use tela_fiscal_core::{DeviceId, InvalidValue, LocalDateTime, SerialNo, Signer};
use ureq::Agent;
use ureq::unversioned::resolver::DefaultResolver;
use ureq::unversioned::transport::{ConnectProxyConnector, Connector, TcpConnector};

pub use certificate::{CertificateError, DeviceCertificate};
pub use registration::{ActivationKey, Registrar, Taxpayer};

use crate::clock::{Clock, SystemClock};
use crate::error::EngineError;
use crate::fdms::{Fdms, FdmsAnswer, FdmsRequest};

/// FDMS itself says that a call can take 30 seconds (§7.4). The rest is for a
/// slow line. It covers everything from the name lookup to the last byte.
const TIMEOUT: Duration = Duration::from_secs(60);
/// Far more than FDMS sends.
const LONGEST_ANSWER: u64 = 1024 * 1024;

/// Which of ZIMRA's two systems a device belongs to (§7.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Environment {
    /// For trying things out. Its receipts mean nothing.
    Test,
    /// Real receipts.
    Production,
}

impl Environment {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Test => "test",
            Self::Production => "production",
        }
    }

    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "test" => Self::Test,
            "production" => Self::Production,
            _ => return None,
        })
    }

    const fn address(self) -> &'static str {
        match self {
            Self::Test => "https://fdmsapitest.zimra.co.zw",
            Self::Production => "https://fdmsapi.zimra.co.zw",
        }
    }
}

/// The device model as registered with ZIMRA. FDMS wants it with every request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceModel {
    name: String,
    version: String,
}

impl DeviceModel {
    /// Both are sent as HTTP headers, so they can only hold plain characters.
    pub fn new(name: &str, version: &str) -> Result<Self, InvalidValue> {
        let sendable = |s: &str| {
            (1..=100).contains(&s.len())
                && s.trim() == s
                && s.bytes().all(|byte| matches!(byte, b' '..=b'~'))
        };
        if sendable(name) && sendable(version) {
            Ok(Self {
                name: name.to_owned(),
                version: version.to_owned(),
            })
        } else {
            Err(InvalidValue {
                what: "device model name or version",
                expected: "1 to 100 plain characters",
            })
        }
    }

    /// Such as `Server`.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Such as `v1`.
    pub fn version(&self) -> &str {
        &self.version
    }
}

/// What ZIMRA has on record for a device. None of it is secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registration {
    /// The device's number.
    pub device: DeviceId,
    /// Which system it belongs to. This can't change later.
    pub environment: Environment,
    /// Part of the name on its certificate.
    pub serial_no: SerialNo,
    /// Sent with every request.
    pub model: DeviceModel,
}

/// Where to reach FDMS, and whose word to take that it is FDMS.
#[derive(Debug, Clone)]
pub struct Server {
    address: String,
    roots: Arc<RootCertStore>,
}

impl Server {
    /// A stand-in for FDMS on this machine, such as `fake-fdms`. `root` is the
    /// PEM certificate that vouches for it. Returns `None` for an address that
    /// isn't `https://localhost` with a port, or a certificate that can't be read.
    pub fn stand_in(address: &str, root: &str) -> Option<Self> {
        let port = address.strip_prefix("https://localhost:")?;
        port.parse::<u16>().ok()?;
        let mut roots = RootCertStore::empty();
        roots
            .add(CertificateDer::from_pem_slice(root.as_bytes()).ok()?)
            .ok()?;
        Some(Self {
            address: address.to_owned(),
            roots: Arc::new(roots),
        })
    }
}

impl From<Environment> for Server {
    fn from(environment: Environment) -> Self {
        Self {
            address: environment.address().to_owned(),
            roots: Arc::new(RootCertStore {
                roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
            }),
        }
    }
}

/// A connection for one device, using its certificate.
///
/// The private key stays in the [`Signer`], which signs each TLS handshake too.
/// Make a new connection after renewing the certificate: FDMS then refuses the
/// old one.
pub struct Connection {
    http: Http,
}

impl Connection {
    /// Prepares a connection. Nothing is sent yet.
    pub fn new(
        registration: &Registration,
        certificate: &DeviceCertificate,
        signer: Arc<dyn Signer>,
    ) -> Result<Self, EngineError> {
        let server = registration.environment.into();
        Self::to_server(&server, registration, certificate, signer)
    }

    /// The same, to a server other than ZIMRA's.
    pub fn to_server(
        server: &Server,
        registration: &Registration,
        certificate: &DeviceCertificate,
        signer: Arc<dyn Signer>,
    ) -> Result<Self, EngineError> {
        certificate.check(registration.device, signer.as_ref())?;
        let tls = tls::with_certificate(&server.roots, certificate, signer)?;
        Ok(Self {
            http: Http::new(server, &registration.model, tls),
        })
    }

    /// How many seconds FDMS's clock was ahead of this machine's at the last
    /// answer. `None` until there is one. The time the answer took counts too, so
    /// a few seconds mean nothing.
    pub fn clock_difference(&self) -> Option<i64> {
        *self
            .http
            .clock_difference
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

impl Fdms for Connection {
    fn call(&self, request: &FdmsRequest<'_>) -> Result<FdmsAnswer, String> {
        self.http.send(&request.path(), request.body)
    }
}

/// Plain requests and answers.
struct Http {
    agent: Agent,
    address: String,
    model: DeviceModel,
    clock_difference: Mutex<Option<i64>>,
}

impl Http {
    fn new(server: &Server, model: &DeviceModel, tls: ClientConfig) -> Self {
        let config = Agent::config_builder()
            // Every status is an answer, for the engine to judge.
            .http_status_as_error(false)
            // FDMS doesn't redirect, and a receipt must not go anywhere else.
            .max_redirects(0)
            .https_only(true)
            .timeout_global(Some(TIMEOUT))
            .user_agent("tela-fiscal")
            .accept("application/json")
            .build();
        let connector =
            ().chain(ConnectProxyConnector::default())
                .chain(TcpConnector::default())
                .chain(tls::TlsConnector::new(tls));
        Self {
            agent: Agent::with_parts(config, connector, DefaultResolver::default()),
            address: server.address.clone(),
            model: model.clone(),
            clock_difference: Mutex::new(None),
        }
    }

    /// Any failure before the whole answer is here is an error. FDMS may have
    /// done what was asked by then.
    fn send(&self, path: &str, body: Option<&str>) -> Result<FdmsAnswer, String> {
        let url = format!("{}{path}", self.address);
        let (name, version) = (self.model.name(), self.model.version());
        let result = match body {
            Some(body) => self
                .agent
                .post(url)
                .header("DeviceModelName", name)
                .header("DeviceModelVersion", version)
                .header("Content-Type", "application/json")
                .send(body),
            None => self
                .agent
                .get(url)
                .header("DeviceModelName", name)
                .header("DeviceModelVersion", version)
                .call(),
        };
        let mut response = result.map_err(|error| error.to_string())?;
        let body = response
            .body_mut()
            .with_config()
            .limit(LONGEST_ANSWER)
            .read_to_string()
            .map_err(|error| error.to_string())?;
        let difference = response
            .headers()
            .get("date")
            .and_then(|date| ahead_of_us(date.to_str().ok()?));
        if difference.is_some() {
            *self
                .clock_difference
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = difference;
        }
        Ok(FdmsAnswer {
            status: response.status().as_u16(),
            body,
        })
    }
}

/// How far a `Date` header is ahead of this machine's clock.
fn ahead_of_us(header: &str) -> Option<i64> {
    let now = SystemClock.now()?;
    // The header is in UTC, but reading it as local time makes it two hours early.
    let in_zimbabwe =
        LocalDateTime::in_zimbabwe(0)?.seconds_since("1970-01-01T00:00:00".parse().ok()?);
    http_date(header)?
        .seconds_since(now)
        .checked_add(in_zimbabwe)
}

/// Reads `Wed, 30 Dec 2026 11:58:03 GMT`, without converting it.
fn http_date(header: &str) -> Option<LocalDateTime> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut parts = header.split_once(", ")?.1.split(' ');
    let (day, month, year, time) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    let month = (1..).zip(MONTHS).find(|(_, name)| *name == month)?.0;
    if parts.next() != Some("GMT") {
        return None;
    }
    let month: u32 = month;
    format!("{year}-{month:02}-{day}T{time}").parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_date_header_is_read() {
        let read = |s| http_date(s).map(|at| at.to_string());
        assert_eq!(
            read("Wed, 30 Dec 2026 11:58:03 GMT").as_deref(),
            Some("2026-12-30T11:58:03")
        );
        assert_eq!(read("Wed, 30 Dec 2026 11:58:03 CAT"), None);
        assert_eq!(read("30 December"), None);
    }

    #[test]
    fn a_model_that_would_break_a_header_is_refused() {
        assert!(DeviceModel::new("Server", "v1").is_ok());
        for bad in ["", " Server", "Ser\r\nver", "Sérver"] {
            assert!(DeviceModel::new(bad, "v1").is_err());
            assert!(DeviceModel::new("Server", bad).is_err());
        }
    }

    #[test]
    fn a_stand_in_can_only_be_on_this_machine() {
        for address in [
            "https://example.com:443",
            "http://localhost:80",
            "https://localhost:1/x",
        ] {
            assert!(Server::stand_in(address, "").is_none());
        }
    }
}
