//! The fake FDMS behind real HTTPS, with registration and client certificates.
//!
//! Like FDMS, it lets a device call only with the latest certificate that it
//! issued to that device (§7.3).

use std::collections::VecDeque;
use std::error::Error;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use rcgen::{
    BasicConstraints, CertificateParams, CertificateSigningRequestParams, DnType, DnValue,
    ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair, date_time_ymd,
};
use rustls::crypto::aws_lc_rs::default_provider;
use rustls::pki_types::PrivateKeyDer;
use rustls::server::WebPkiClientVerifier;
use rustls::{
    RootCertStore, ServerConfig, ServerConnection, StreamOwned, SupportedProtocolVersion,
};
use serde::Deserialize;
use serde_json::json;
use tela_fiscal_core::DeviceId;

use crate::{Answer, FakeFdms, problem};

pub use rustls::version::{TLS12, TLS13};

/// What the server has on record for its one device.
#[derive(Debug, Clone)]
pub struct Device {
    /// Its number.
    pub id: DeviceId,
    /// Its serial number.
    pub serial_no: String,
    /// Works once.
    pub activation_key: String,
    /// The answer to getConfig.
    pub config: String,
}

/// Something to go wrong with one registration or renewal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    /// The connection breaks before anything is done.
    Lost,
    /// It is done, but the connection breaks before the answer.
    AnswerLost,
    /// The certificate is for some other key.
    WrongKey,
    /// The server refuses with this status, without doing anything.
    Refused(u16),
}

/// One request, as it arrived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    /// The method and the path.
    pub line: String,
    /// The headers, with names in lower case.
    pub headers: Vec<(String, String)>,
    /// The body.
    pub body: String,
}

/// A running server. It stops with the process.
pub struct HttpsFdms {
    address: String,
    root: String,
    shared: Arc<Shared>,
}

struct Shared {
    fdms: Arc<FakeFdms>,
    device: Device,
    issuer: Issuer<'static, KeyPair>,
    state: Mutex<State>,
}

struct State {
    activation_key: Option<String>,
    /// The latest certificate issued, as DER.
    latest: Option<Vec<u8>>,
    trouble: VecDeque<Trouble>,
    seen: Vec<Seen>,
    date: Option<String>,
    silent: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Verify {
    activation_key: String,
    device_serial_no: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Register {
    activation_key: String,
    certificate_request: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Renew {
    certificate_request: String,
}

const MALFORMED: (u16, &str) = (400, "");

impl HttpsFdms {
    /// Starts listening on a free port of this machine.
    pub fn start(
        fdms: Arc<FakeFdms>,
        device: Device,
        versions: &[&'static SupportedProtocolVersion],
    ) -> Result<Self, Box<dyn Error>> {
        let mut authority = CertificateParams::default();
        authority.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let key = KeyPair::generate()?;
        let root = authority.self_signed(&key)?;
        let issuer = Issuer::new(authority, key);

        let server_key = KeyPair::generate()?;
        let server = CertificateParams::new(vec!["localhost".to_owned()])?
            .signed_by(&server_key, &issuer)?;
        let mut roots = RootCertStore::empty();
        roots.add(root.der().clone())?;
        let provider = Arc::new(default_provider());
        let verifier =
            WebPkiClientVerifier::builder_with_provider(Arc::new(roots), Arc::clone(&provider))
                .allow_unauthenticated()
                .build()?;
        let config = ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(versions)?
            .with_client_cert_verifier(verifier)
            .with_single_cert(
                vec![server.der().clone()],
                PrivateKeyDer::try_from(server_key.serialize_der())?,
            )?;

        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let address = format!("https://localhost:{}", listener.local_addr()?.port());
        let shared = Arc::new(Shared {
            fdms,
            state: Mutex::new(State {
                activation_key: Some(device.activation_key.clone()),
                latest: None,
                trouble: VecDeque::new(),
                seen: Vec::new(),
                date: None,
                silent: false,
            }),
            device,
            issuer,
        });
        let (config, serving) = (Arc::new(config), Arc::clone(&shared));
        std::thread::spawn(move || {
            for socket in listener.incoming().flatten() {
                let (config, serving) = (Arc::clone(&config), Arc::clone(&serving));
                // A broken connection is the other side's to deal with.
                std::thread::spawn(move || serving.serve(socket, config).ok());
            }
        });
        Ok(Self {
            address,
            root: root.pem(),
            shared,
        })
    }

    /// Such as `https://localhost:49152`.
    pub fn address(&self) -> &str {
        &self.address
    }

    /// The certificate that vouches for this server, in PEM.
    pub fn root(&self) -> &str {
        &self.root
    }

    /// Makes the next registration or renewal go wrong.
    pub fn trouble(&self, trouble: Trouble) {
        self.shared.state().trouble.push_back(trouble);
    }

    /// Lets the activation key be used again, as ZIMRA's portal can.
    pub fn reset_activation(&self) {
        self.shared.state().activation_key = Some(self.shared.device.activation_key.clone());
    }

    /// Sends this as the `Date` header from now on.
    pub fn set_date(&self, date: &str) {
        self.shared.state().date = Some(date.to_owned());
    }

    /// Takes requests from now on, but answers none, like a network that is on
    /// but leads nowhere. Or answers again.
    pub fn stay_silent(&self, silent: bool) {
        self.shared.state().silent = silent;
    }

    /// Every request so far.
    pub fn seen(&self) -> Vec<Seen> {
        self.shared.state().seen.clone()
    }
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Answers requests until the other side stops or something breaks.
    fn serve(&self, socket: TcpStream, config: Arc<ServerConfig>) -> Result<(), Box<dyn Error>> {
        socket.set_read_timeout(Some(Duration::from_secs(20)))?;
        let mut stream = BufReader::new(StreamOwned::new(ServerConnection::new(config)?, socket));
        while let Some(seen) = read_request(&mut stream)? {
            let caller = stream
                .get_ref()
                .conn
                .peer_certificates()
                .and_then(|chain| chain.first())
                .map(|certificate| certificate.as_ref().to_vec());
            self.state().seen.push(seen.clone());
            if self.state().silent {
                // Until the other side gives up.
                stream.read_to_end(&mut Vec::new())?;
                return Ok(());
            }
            let Some((status, body)) = self.answer(&seen, caller.as_deref()) else {
                return Ok(());
            };
            let date = self.state().date.clone();
            let date = date.map_or_else(String::new, |date| format!("Date: {date}\r\n"));
            // In chunks, as ZIMRA's kind of server usually does.
            write!(
                stream.get_mut(),
                "HTTP/1.1 {status} Status\r\nContent-Type: application/json\r\n{date}\
                 Transfer-Encoding: chunked\r\n\r\n{:x}\r\n{body}\r\n0\r\n\r\n",
                body.len()
            )?;
            stream.get_mut().flush()?;
        }
        Ok(())
    }

    fn answer(&self, seen: &Seen, caller: Option<&[u8]>) -> Option<(u16, String)> {
        let refuse = |status| Some((status, problem(status, "")));
        let named = |name: &str| seen.headers.iter().any(|(header, _)| header == name);
        if !named("devicemodelname") || !named("devicemodelversion") {
            return refuse(400);
        }
        let (method, path) = seen.line.split_once(' ')?;
        let public = format!("/Public/v1/{}/", self.device.id);
        if let Some(operation) = path.strip_prefix(&public) {
            return match (method, operation) {
                ("POST", "VerifyTaxpayerInformation") => finish(self.verify(&seen.body)),
                ("POST", "RegisterDevice") => self.troubled(|trouble| {
                    let request: Register =
                        serde_json::from_str(&seen.body).map_err(|_| MALFORMED)?;
                    self.check_key(&request.activation_key)?;
                    let answer = self.issue(&request.certificate_request, trouble)?;
                    self.state().activation_key = None;
                    Ok(answer)
                }),
                _ => refuse(404),
            };
        }
        if caller.is_none() || caller != self.state().latest.as_deref() {
            return refuse(401);
        }
        match path.rsplit('/').next()? {
            "IssueCertificate" if method == "POST" => self.troubled(|trouble| {
                let request: Renew = serde_json::from_str(&seen.body).map_err(|_| MALFORMED)?;
                self.issue(&request.certificate_request, trouble)
            }),
            "GetConfig" if method == "GET" => self.troubled(|_| Ok(self.device.config.clone())),
            _ => self
                .fdms
                .handle(path, (method == "POST").then_some(seen.body.as_str())),
        }
    }

    fn troubled(&self, work: impl FnOnce(Option<Trouble>) -> Answer) -> Option<(u16, String)> {
        let trouble = self.state().trouble.pop_front();
        match trouble {
            Some(Trouble::Lost) => return None,
            Some(Trouble::Refused(status)) => return Some((status, problem(status, ""))),
            _ => {}
        }
        let answer = finish(work(trouble));
        answer.filter(|_| trouble != Some(Trouble::AnswerLost))
    }

    fn check_key(&self, sent: &str) -> Result<(), (u16, &'static str)> {
        match &self.state().activation_key {
            Some(key) if key.eq_ignore_ascii_case(sent) => Ok(()),
            _ => Err((422, "DEV02")),
        }
    }

    fn verify(&self, body: &str) -> Answer {
        let request: Verify = serde_json::from_str(body).map_err(|_| MALFORMED)?;
        self.check_key(&request.activation_key)?;
        if request.device_serial_no != self.device.serial_no {
            return Err((422, "DEV01"));
        }
        Ok(json!({
            "operationID": "FAKE",
            "taxPayerName": "Example Traders",
            "taxPayerTIN": "1234567890",
            "deviceBranchName": "First Street",
            "deviceBranchAddress": {"province": "Harare", "city": "Harare"},
        })
        .to_string())
    }

    /// Signs a certificate request. Reading it also checks its signature.
    fn issue(&self, request: &str, trouble: Option<Trouble>) -> Answer {
        const INVALID: (u16, &str) = (422, "DEV03");
        let mut request =
            CertificateSigningRequestParams::from_pem(request).map_err(|_| INVALID)?;
        let expected = format!(
            "ZIMRA-{}-{:010}",
            self.device.serial_no,
            self.device.id.get()
        );
        let subject = &request.params.distinguished_name;
        if subject.iter().count() != 1
            || subject.get(&DnType::CommonName) != Some(&DnValue::Utf8String(expected))
        {
            return Err(INVALID);
        }
        request.params.not_after = date_time_ymd(2036, 6, 30);
        request.params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
        let certificate = if trouble == Some(Trouble::WrongKey) {
            KeyPair::generate().and_then(|key| request.params.signed_by(&key, &self.issuer))
        } else {
            request.signed_by(&self.issuer)
        }
        .map_err(|_| INVALID)?;
        self.state().latest = Some(certificate.der().to_vec());
        Ok(json!({"operationID": "FAKE", "certificate": certificate.pem()}).to_string())
    }
}

fn finish(answer: Answer) -> Option<(u16, String)> {
    Some(match answer {
        Ok(body) => (200, body),
        Err((status, code)) => (status, problem(status, code)),
    })
}

/// Reads one request. `None` once the other side has nothing more to ask.
fn read_request(stream: &mut impl BufRead) -> Result<Option<Seen>, Box<dyn Error>> {
    let mut line = String::new();
    if stream.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    let line = line
        .trim_end()
        .strip_suffix(" HTTP/1.1")
        .ok_or("not HTTP/1.1")?
        .to_owned();
    let mut headers = Vec::new();
    loop {
        let mut header = String::new();
        stream.read_line(&mut header)?;
        let Some((name, value)) = header.trim_end().split_once(": ") else {
            break;
        };
        headers.push((name.to_lowercase(), value.to_owned()));
    }
    let length = headers
        .iter()
        .find(|(name, _)| name == "content-length")
        .map_or(Ok(0), |(_, value)| value.parse())?;
    let mut body = vec![0; length];
    stream.read_exact(&mut body)?;
    Ok(Some(Seen {
        line,
        headers,
        body: String::from_utf8(body)?,
    }))
}
