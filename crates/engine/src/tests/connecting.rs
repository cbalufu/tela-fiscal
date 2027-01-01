//! Registering, renewing and sending over real HTTPS, to a stand-in for FDMS.

use std::sync::{Arc, OnceLock};

use fake_fdms::FakeFdms;
use fake_fdms::https::{self, HttpsFdms, TLS12, TLS13, Trouble};
use rsa::pkcs1v15;
use rsa::pkcs8::EncodePublicKey;
use rsa::rand_core::UnwrapErr;
use rsa::signature::SignatureEncoding;
use rsa::signature::hazmat::PrehashSigner;
use tela_fiscal_core::*;

use super::support::*;
use crate::*;

const KEY: &str = "12AXC178";

fn registration() -> Result<Registration> {
    Ok(Registration {
        device: device_id()?,
        environment: Environment::Test,
        // The kind of serial number in ZIMRA's own example (§4.2).
        serial_no: "SN: 001".parse()?,
        model: DeviceModel::new("Server", "v1")?,
    })
}

struct Rig {
    // Kept so that the folder outlives the database in it.
    engine: Engine,
    fdms: HttpsFdms,
    server: Server,
    registrar: Registrar,
    _folder: Folder,
}

impl Rig {
    fn new() -> Result<Self> {
        Self::with(&[&TLS13, &TLS12], Some(signer().public_key_der()?))
    }

    fn with(
        versions: &[&'static rustls::SupportedProtocolVersion],
        key: Option<Vec<u8>>,
    ) -> Result<Self> {
        let folder = Folder::new()?;
        let device = https::Device {
            id: device_id()?,
            serial_no: "SN: 001".to_owned(),
            activation_key: KEY.to_owned(),
            config: CONFIG.to_owned(),
        };
        let fake = Arc::new(FakeFdms::new(device_id()?, key));
        let fdms = HttpsFdms::start(fake, device, versions)?;
        let server = Server::stand_in(fdms.address(), fdms.root()).ok_or("no server")?;
        Ok(Self {
            engine: Engine::open_with_clock(folder.database(), TestClock::new())?,
            registrar: Registrar::to_server(&server, registration()?)?,
            fdms,
            server,
            _folder: folder,
        })
    }

    fn register(&self) -> std::result::Result<DeviceCertificate, EngineError> {
        let key = KEY.parse().map_err(|_| EngineError::NoClock)?;
        self.engine
            .register(&self.registrar, &key, signer().as_ref())
    }

    fn connect(
        &self,
        certificate: &DeviceCertificate,
        signer: Arc<dyn Signer>,
    ) -> Result<Connection> {
        Ok(Connection::to_server(
            &self.server,
            &registration()?,
            certificate,
            signer,
        )?)
    }
}

/// Whether FDMS refused with this status and code.
fn refused<T>(result: std::result::Result<T, EngineError>, status: u16, code: &str) -> bool {
    matches!(result, Err(EngineError::FdmsRefused { status: s, code: c, .. })
        if s == status && c == code)
}

#[test]
fn a_new_device_registers_and_does_a_whole_day() -> Result {
    for version in [&TLS12, &TLS13] {
        let rig = Rig::with(&[version], Some(signer().public_key_der()?))?;
        let taxpayer = rig.registrar.taxpayer(&KEY.parse()?)?;
        assert_eq!(taxpayer.name, "Example Traders");
        assert_eq!(taxpayer.branch, "First Street");

        let certificate = rig.register()?;
        assert_eq!(certificate.name(), "ZIMRA-SN: 001-0000000321");
        assert_eq!(certificate.valid_till().to_string(), "2036-06-30T02:00:00");
        assert_eq!(certificate.renew_from().to_string(), "2036-05-31T02:00:00");
        assert_eq!(
            rig.engine.certificate(device_id()?)?,
            Some(certificate.clone())
        );
        assert_eq!(
            rig.engine.registration(device_id()?)?,
            Some(registration()?)
        );

        let connection = rig.connect(&certificate, signer())?;
        let last = rig
            .engine
            .add_device_from_fdms(device_id()?, &connection, None)?;
        assert_eq!(last, LastNumbers::default());
        let device = rig.engine.device(device_id()?, signer())?;
        device.refresh_config(&connection)?;
        device.open_day()?;
        device.submit(&key_of("a")?, &sale("INV-1")?)?;
        device.submit(&key_of("b")?, &credit("CN-1", 1, "-1.00")?)?;
        send_all(&device, &connection)?;
        assert!(matches!(close(&device, &connection)?, Closing::Closed(_)));
        let status = device.fdms_status(&connection)?;
        assert_eq!(status.last_global_no.map(|no| no.get()), Some(2));
    }
    Ok(())
}

#[test]
fn each_request_has_the_headers_and_the_exact_body() -> Result {
    let rig = Rig::new()?;
    let connection = rig.connect(&rig.register()?, signer())?;
    let body = r#"{"fiscalDayNo":1,"fiscalDayOpened":"2026-12-30T08:00:00"}"#;
    connection.call(&FdmsRequest {
        device: device_id()?,
        operation: "OpenDay",
        body: Some(body),
    })?;
    let seen = rig.fdms.seen();
    let last = seen.last().ok_or("nothing arrived")?;
    assert_eq!(last.line, "POST /Device/v1/321/OpenDay");
    assert_eq!(last.body, body);
    for (name, value) in [
        ("devicemodelname", "Server"),
        ("devicemodelversion", "v1"),
        ("content-type", "application/json"),
        ("accept", "application/json"),
    ] {
        assert!(
            last.headers.contains(&(name.to_owned(), value.to_owned())),
            "{name}"
        );
    }
    Ok(())
}

#[test]
fn a_wrong_activation_key_is_refused_and_never_repeated_back() -> Result {
    let rig = Rig::new()?;
    let wrong = "WRONG123".parse()?;
    let error = rig.registrar.taxpayer(&wrong).err().ok_or("accepted")?;
    assert!(!format!("{error} {error:?}").contains("WRONG123"));
    assert!(refused::<()>(Err(error), 422, "DEV02"));
    Ok(())
}

#[test]
fn a_lost_registration_can_be_tried_again() -> Result {
    let rig = Rig::new()?;
    // It never arrived, so the activation key still works.
    rig.fdms.trouble(Trouble::Lost);
    assert!(matches!(rig.register(), Err(EngineError::NoAnswer(_))));
    // It arrived, so the key is used up, and only ZIMRA can help.
    rig.fdms.trouble(Trouble::AnswerLost);
    assert!(matches!(rig.register(), Err(EngineError::NoAnswer(_))));
    assert_eq!(rig.engine.certificate(device_id()?)?, None);
    assert!(refused(rig.register(), 422, "DEV02"));
    rig.fdms.reset_activation();
    rig.register()?;
    Ok(())
}

#[test]
fn a_certificate_for_another_key_is_not_saved() -> Result {
    let rig = Rig::new()?;
    rig.fdms.trouble(Trouble::WrongKey);
    assert!(matches!(
        rig.register(),
        Err(EngineError::Certificate(CertificateError::WrongKey))
    ));
    assert_eq!(rig.engine.certificate(device_id()?)?, None);
    Ok(())
}

#[test]
fn a_certificate_is_not_used_for_another_device() -> Result {
    let rig = Rig::new()?;
    let certificate = rig.register()?;
    let other = Registration {
        device: DeviceId::new(322)?,
        ..registration()?
    };
    assert!(matches!(
        Connection::to_server(&rig.server, &other, &certificate, signer()),
        Err(EngineError::Certificate(CertificateError::WrongDevice))
    ));
    Ok(())
}

#[test]
fn only_the_latest_certificate_works() -> Result {
    let rig = Rig::new()?;
    let first = rig.connect(&rig.register()?, signer())?;
    rig.engine
        .add_device_from_fdms(device_id()?, &first, None)?;
    let device = rig.engine.device(device_id()?, signer())?;
    let renewed = rig.engine.renew_certificate(&device, &first)?;
    assert_eq!(rig.engine.certificate(device_id()?)?, Some(renewed.clone()));
    assert!(refused(device.fdms_status(&first), 401, ""));
    device.fdms_status(&rig.connect(&renewed, signer())?)?;
    Ok(())
}

#[test]
fn a_server_that_cannot_prove_itself_gets_nothing() -> Result {
    let rig = Rig::new()?;
    let stranger = Rig::new()?;
    // The right address, but trusting only someone else.
    let server = Server::stand_in(rig.fdms.address(), stranger.fdms.root()).ok_or("no server")?;
    let registrar = Registrar::to_server(&server, registration()?)?;
    assert!(matches!(
        registrar.taxpayer(&KEY.parse()?),
        Err(EngineError::NoAnswer(_))
    ));
    assert!(rig.fdms.seen().is_empty());
    Ok(())
}

#[test]
fn a_device_stays_in_its_environment() -> Result {
    let folder = Folder::new()?;
    let engine = Engine::open(folder.database())?;
    engine.save_registration(&registration()?)?;
    // A mistyped serial number can be put right.
    let corrected = Registration {
        serial_no: "SN-2".parse()?,
        ..registration()?
    };
    engine.save_registration(&corrected)?;
    let moved = Registration {
        environment: Environment::Production,
        ..corrected.clone()
    };
    assert!(engine.save_registration(&moved).is_err());
    assert_eq!(engine.registration(device_id()?)?, Some(corrected));
    Ok(())
}

#[test]
fn a_device_with_an_open_day_is_not_taken_over() -> Result {
    let rig = Rig::new()?;
    let connection = rig.connect(&rig.register()?, signer())?;
    connection.call(&FdmsRequest {
        device: device_id()?,
        operation: "OpenDay",
        body: Some(r#"{"fiscalDayNo":1,"fiscalDayOpened":"2026-12-30T08:00:00"}"#),
    })?;
    assert!(matches!(
        rig.engine
            .add_device_from_fdms(device_id()?, &connection, None),
        Err(EngineError::DayOpenAtFdms)
    ));
    Ok(())
}

#[test]
fn the_clocks_are_compared() -> Result {
    let rig = Rig::new()?;
    let connection = rig.connect(&rig.register()?, signer())?;
    let ask = || {
        connection.call(&FdmsRequest {
            device: device_id().map_err(|error| error.to_string())?,
            operation: "GetStatus",
            body: None,
        })
    };
    ask()?;
    assert_eq!(connection.clock_difference(), None);
    // The year 1970, in the time zone of the header.
    rig.fdms.set_date("Thu, 01 Jan 1970 00:00:00 GMT");
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    ask()?;
    let behind = connection.clock_difference().ok_or("no difference")?;
    assert!(
        (behind + i64::try_from(now.as_secs())?).abs() <= 5,
        "{behind}"
    );
    Ok(())
}

#[test]
fn a_clock_far_ahead_stops_signing_until_it_is_right() -> Result {
    const PAST: &str = "Thu, 01 Jan 1970 00:00:00 GMT";
    let rig = Rig::new()?;
    let connection = rig.connect(&rig.register()?, signer())?;
    rig.engine
        .add_device_from_fdms(device_id()?, &connection, None)?;
    let device = rig.engine.device(device_id()?, signer())?;
    device.refresh_config(&connection)?;
    let asked = || rig.fdms.seen().len();
    // Nothing is known yet, so nothing is asked or refused.
    let before = asked();
    device.check_clock(&connection);
    assert_eq!(asked(), before);
    device.open_day()?;
    let first = device.submit(&key_of("1")?, &sale("1")?)?;

    rig.fdms.set_date(PAST);
    device.fdms_status(&connection)?;
    device.check_clock(&connection);
    let refused = device.submit(&key_of("2")?, &sale("2")?);
    assert!(matches!(refused, Err(EngineError::ClockAhead(_))));
    // A receipt that was issued before can still be asked for again.
    assert_eq!(device.submit(&key_of("1")?, &sale("1")?)?, first);

    // The clock was set right, which the next check finds out by asking.
    rig.fdms.set_date("Tue, 01 Jan 2999 00:00:00 GMT");
    let before = asked();
    device.check_clock(&connection);
    assert_eq!(asked(), before + 1);
    device.submit(&key_of("2")?, &sale("2")?)?;
    device.check_clock(&connection);
    assert_eq!(asked(), before + 1);
    Ok(())
}

/// A 2048-bit RSA key made for this run.
struct RsaSigner;

fn rsa_key() -> &'static rsa::PrivateKey {
    static KEY: OnceLock<rsa::PrivateKey> = OnceLock::new();
    KEY.get_or_init(|| {
        rsa::PrivateKey::new(&mut UnwrapErr(getrandom::SysRng), 2048)
            .unwrap_or_else(|_| std::process::abort())
    })
}

impl Signer for RsaSigner {
    fn algorithm(&self) -> KeyAlgorithm {
        KeyAlgorithm::Rsa2048
    }

    fn public_key_der(&self) -> std::result::Result<Vec<u8>, SignError> {
        rsa_key()
            .to_public_key()
            .to_public_key_der()
            .map(|der| der.as_bytes().to_vec())
            .map_err(|_| SignError::Malformed)
    }

    fn sign_digest(&self, digest: &[u8; 32]) -> std::result::Result<Signed, SignError> {
        let signature = pkcs1v15::SigningKey::<sha2::Sha256>::new(rsa_key().clone())
            .sign_prehash(digest)
            .map_err(|_| SignError::Malformed)?;
        RsaSignature::from_bytes(&signature.to_vec()).map(Signed::Rsa2048)
    }

    fn protection(&self) -> KeyProtection {
        KeyProtection::Software
    }
}

#[test]
fn an_rsa_key_registers_and_connects() -> Result {
    // The server offers TLS 1.3, which can't be used with this kind of key.
    let rig = Rig::with(&[&TLS13, &TLS12], None)?;
    let signer: Arc<dyn Signer> = Arc::new(RsaSigner);
    let certificate = rig
        .engine
        .register(&rig.registrar, &KEY.parse()?, signer.as_ref())?;
    let connection = rig.connect(&certificate, signer)?;
    rig.engine
        .add_device_from_fdms(device_id()?, &connection, None)?;
    Ok(())
}

#[test]
fn a_key_file_opens_only_with_its_passphrase() -> Result {
    let folder = Folder::new()?;
    let path = folder.path().join("device.key");
    let good = "correct horse battery";
    assert!(matches!(
        SoftwareKey::create(&path, "short"),
        Err(KeyFileError::WeakPassphrase)
    ));
    assert!(!path.exists());
    let made = SoftwareKey::create(&path, good)?;
    let opened = SoftwareKey::open(&path, good)?;
    assert_eq!(made.public_key_der()?, opened.public_key_der()?);
    sign_checked(&opened, &[7; 32])?;
    assert!(matches!(
        SoftwareKey::open(&path, "wrong horse battery"),
        Err(KeyFileError::CannotOpen)
    ));
    // The only copy of a key is never written over.
    let before = std::fs::read(&path)?;
    assert!(matches!(
        SoftwareKey::create(&path, good),
        Err(KeyFileError::File(_))
    ));
    assert_eq!(std::fs::read(&path)?, before);
    assert!(before.starts_with(b"-----BEGIN ENCRYPTED PRIVATE KEY-----"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path)?.permissions().mode() & 0o777,
            0o600
        );
    }
    Ok(())
}

/// ZIMRA's own example (§12.2.1.2), which is for another country's device.
#[test]
fn zimras_example_certificate_can_be_read() -> Result {
    let certificate = DeviceCertificate::from_pem(include_str!("zimra-example.pem"))?;
    assert_eq!(certificate.name(), "ZRB-eVFD-0000000042");
    assert_eq!(certificate.valid_till().to_string(), "2020-10-12T17:57:05");
    assert!(DeviceCertificate::from_pem("-----BEGIN CERTIFICATE-----").is_err());
    assert!(DeviceCertificate::from_pem("").is_err());
    Ok(())
}

#[test]
fn asking_for_the_time_does_not_hold_up_a_sale() -> Result {
    let rig = Rig::new()?;
    let certificate = rig.register()?;
    let connection = rig.connect(&certificate, signer())?;
    rig.engine
        .add_device_from_fdms(device_id()?, &connection, None)?;
    let device = rig.engine.device(device_id()?, signer())?;
    // Something takes the connection, and never says a word.
    let silent = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    let address = format!("https://localhost:{}", silent.local_addr()?.port());
    let server = Server::stand_in(&address, rig.fdms.root()).ok_or("no server")?;
    let connection = Connection::to_server(&server, &registration()?, &certificate, signer())?;
    let started = std::time::Instant::now();
    device.ask_clock(&connection);
    assert!(started.elapsed().as_secs() < 20);
    Ok(())
}

#[test]
fn a_clock_that_cannot_be_checked_holds_up_only_one_sale() -> Result {
    let rig = Rig::new()?;
    let connection = rig.connect(&rig.register()?, signer())?;
    rig.engine
        .add_device_from_fdms(device_id()?, &connection, None)?;
    let device = rig.engine.device(device_id()?, signer())?;
    device.refresh_config(&connection)?;
    // The clock looks far ahead, as it also does when a phone has slept.
    rig.fdms.set_date("Thu, 01 Jan 1970 00:00:00 GMT");
    device.fdms_status(&connection)?;
    rig.fdms.stay_silent(true);
    let asked = || rig.fdms.seen().len();
    let before = asked();
    for _ in 0..3 {
        device.check_clock(&connection);
    }
    assert_eq!(asked(), before + 1);
    // Without an answer, the shop can sell.
    device.open_day()?;

    // Any answer after that makes the next sale check again.
    rig.fdms.stay_silent(false);
    device.fdms_status(&connection)?;
    device.check_clock(&connection);
    let refused = device.submit(&key_of("1")?, &sale("1")?);
    assert!(matches!(refused, Err(EngineError::ClockAhead(_))));
    Ok(())
}
