//! What each command does.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tela_fiscal_engine::core::{Currency, DeviceId, Signer};
use tela_fiscal_engine::{
    ActivationKey, Connection, Device, DeviceCertificate, DeviceModel, Engine, EngineError,
    Environment, Fdms, FdmsDay, FdmsRequest, Registrar, Registration, Server, SoftwareKey,
};

use crate::terminal::Person;

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

const HELP: &str = "\
Tela, for ZIMRA's TEST system only. Not affiliated with or endorsed by ZIMRA.

  tela register --device <number> --serial <serial number>
                --model-name <name> --model-version <version>
      Registers a device. Asks for the activation key without showing it.
  tela status --device <number>
      Asks ZIMRA where the device stands.
  tela test-day --device <number>
      Opens a day, issues an invoice and a credit note, and closes the day. Add
      --second-currency <code> to do the same in another currency too.
  tela renew --device <number>
      Renews the device certificate.

  --folder <folder>   Where Tela keeps the device's key and records.
                      Without it, tela-data in the current folder.";

/// The last receipt or day number, for people.
fn number(no: Option<u32>) -> String {
    no.map_or_else(|| "none yet".to_owned(), |no| no.to_string())
}

/// Runs one command. `server` says where an environment is.
pub(crate) fn run(
    arguments: &[String],
    person: &mut dyn Person,
    server: &dyn Fn(Environment) -> Server,
) -> Result {
    let Some((command, options)) = arguments.split_first() else {
        person.tell(HELP);
        return Ok(());
    };
    match command.as_str() {
        "register" => register(
            &Options::read(
                options,
                &["device", "serial", "model-name", "model-version", "folder"],
            )?,
            person,
            server,
        ),
        "status" => status(
            &Options::read(options, &["device", "folder"])?,
            person,
            server,
        ),
        "test-day" => test_day(
            &Options::read(options, &["device", "second-currency", "folder"])?,
            person,
            server,
        ),
        "renew" => renew(
            &Options::read(options, &["device", "folder"])?,
            person,
            server,
        ),
        "help" | "--help" | "-h" => {
            person.tell(HELP);
            Ok(())
        }
        // Not repeated: it could be something secret in the wrong place.
        _ => Err("there is no such command; see `tela help`".into()),
    }
}

/// `--name value` pairs.
struct Options<'a>(Vec<(&'a str, &'a str)>);

impl<'a> Options<'a> {
    fn read(arguments: &'a [String], known: &[&str]) -> Result<Self> {
        let mut options: Vec<(&str, &str)> = Vec::new();
        let mut rest = arguments.iter();
        while let Some(argument) = rest.next() {
            let name = argument.strip_prefix("--").unwrap_or_default();
            let name = name.split('=').next().unwrap_or_default();
            if name.contains("key") || name.contains("pass") {
                return Err(
                    "never put a key or passphrase in a command: other programs can see it, and \
                     it stays in the history. Leave it out, and Tela asks for it. If the key was \
                     real, clear it from your terminal's history"
                        .into(),
                );
            }
            // Not repeated, for the same reason.
            if !known.contains(&name) || argument.contains('=') {
                return Err(
                    "there is an option that this command doesn't have; see `tela help`".into(),
                );
            }
            if options.iter().any(|(given, _)| *given == name) {
                return Err(format!("--{name} is there twice").into());
            }
            let value = rest
                .next()
                .ok_or_else(|| format!("--{name} needs a value"))?;
            options.push((name, value.trim()));
        }
        Ok(Self(options))
    }

    fn get(&self, name: &str) -> Option<&'a str> {
        let found = self.0.iter().find(|(given, _)| *given == name);
        found.map(|(_, value)| *value)
    }

    fn need(&self, name: &str) -> Result<&'a str> {
        self.get(name)
            .ok_or_else(|| format!("--{name} is missing; see `tela help`").into())
    }

    fn device(&self) -> Result<DeviceId> {
        let number = self.need("device")?.parse();
        let number = number.map_err(|_| "--device needs the number that ZIMRA gave the device")?;
        Ok(DeviceId::new(number)?)
    }

    fn folder(&self) -> PathBuf {
        self.get("folder").unwrap_or("tela-data").into()
    }
}

fn key_file(folder: &Path, device: DeviceId) -> PathBuf {
    folder.join(format!("device-{device}.key"))
}

fn register(
    options: &Options<'_>,
    person: &mut dyn Person,
    server: &dyn Fn(Environment) -> Server,
) -> Result {
    let registration = Registration {
        device: options.device()?,
        environment: Environment::Test,
        serial_no: options.need("serial")?.parse()?,
        model: DeviceModel::new(options.need("model-name")?, options.need("model-version")?)?,
    };
    let device = registration.device;
    let folder = options.folder();
    make_private(&folder)?;
    let engine = Engine::open(folder.join("tela.db"))?;
    let key_file = key_file(&folder, device);
    let place = server(registration.environment);
    let mut opened = None;
    if let Some(certificate) = engine.certificate(device)? {
        // Registered before, but something may have stopped it from finishing.
        let signer = open_key(&key_file, person)?;
        let connection =
            Connection::to_server(&place, &registration, &certificate, Arc::clone(&signer))?;
        let probe = FdmsRequest {
            device,
            operation: "GetStatus",
            body: None,
        };
        if connection.call(&probe)?.status != 401 {
            return finish(&engine, &registration, &certificate, signer, person, server);
        }
        person.tell(
            "ZIMRA no longer accepts this device's certificate, so it has to be registered again. \
             First choose Reset Device Activation for it in ZIMRA's portal.",
        );
        opened = Some(signer);
    }

    let registrar = Registrar::to_server(&place, registration.clone())?;
    let activation: ActivationKey = person
        .ask_secret("Activation key (it won't show as you type)")?
        .parse()?;
    let taxpayer = registrar.taxpayer(&activation).map_err(explained)?;
    person.tell(&format!(
        "ZIMRA's test system says that device {device} belongs to:\n  {}\n  TIN {}\n  Branch: {}",
        taxpayer.name, taxpayer.tin, taxpayer.branch
    ));
    let answer = person.ask("Register it? This uses up the activation key. Type yes")?;
    if !answer.eq_ignore_ascii_case("yes") {
        return Err("not registered, and the activation key was not used".into());
    }

    let signer = if let Some(signer) = opened {
        signer
    } else if key_file.exists() {
        // From an attempt that failed. FDMS may have tied the device to it.
        open_key(&key_file, person)?
    } else {
        person.tell("Choose a passphrase to protect the device's signing key. Keep it safe: without it, the device has to be registered again.");
        let passphrase = person.ask_secret("New passphrase, at least 12 characters")?;
        if *passphrase != *person.ask_secret("The same passphrase again")? {
            return Err("the passphrases are different; nothing was registered".into());
        }
        Arc::new(SoftwareKey::create(&key_file, &passphrase)?)
    };
    let certificate = engine
        .register(&registrar, &activation, signer.as_ref())
        .map_err(explained)?;
    person.tell(&format!(
        "Registered as {}. The certificate is valid until {}.",
        certificate.name(),
        certificate.valid_till()
    ));
    finish(&engine, &registration, &certificate, signer, person, server)
}

/// Makes the first call with the new certificate, and gets the device ready.
fn finish(
    engine: &Engine,
    registration: &Registration,
    certificate: &DeviceCertificate,
    signer: Arc<dyn Signer>,
    person: &mut dyn Person,
    server: &dyn Fn(Environment) -> Server,
) -> Result {
    let connection = Connection::to_server(
        &server(registration.environment),
        registration,
        certificate,
        Arc::clone(&signer),
    )?;
    let device = match engine.device(registration.device, Arc::clone(&signer)) {
        Err(EngineError::UnknownDevice(id)) => {
            let last = engine
                .add_device_from_fdms(id, &connection)
                .map_err(explained)?;
            if last.global_no.is_some() || last.day_no.is_some() {
                person.tell(
                    "This device has been used before. Tela continues after ZIMRA's last numbers.",
                );
            }
            engine.device(id, signer)?
        }
        other => other?,
    };
    show(&device, &connection, certificate, person)
}

fn status(
    options: &Options<'_>,
    person: &mut dyn Person,
    server: &dyn Fn(Environment) -> Server,
) -> Result {
    let (_engine, device, certificate, connection) = open(options, person, server)?;
    show(&device, &connection, &certificate, person)
}

fn test_day(
    options: &Options<'_>,
    person: &mut dyn Person,
    server: &dyn Fn(Environment) -> Server,
) -> Result {
    let mut currencies: Vec<Currency> = vec!["USD".parse()?];
    if let Some(code) = options.get("second-currency") {
        let second = code.parse()?;
        if currencies.contains(&second) {
            return Err("the first currency is USD already; choose another".into());
        }
        currencies.push(second);
    }
    let (engine, device, _, connection) = open(options, person, server)?;
    let registration = engine.registration(device.id())?;
    if registration.is_none_or(|it| it.environment != Environment::Test) {
        return Err("this only runs on a device of ZIMRA's test system".into());
    }
    crate::test_day::run(&device, &connection, &currencies, person)
}

fn renew(
    options: &Options<'_>,
    person: &mut dyn Person,
    server: &dyn Fn(Environment) -> Server,
) -> Result {
    let (engine, device, _, connection) = open(options, person, server)?;
    let status = device.fdms_status(&connection).map_err(explained)?;
    if status.day != FdmsDay::Closed {
        return Err("a fiscal day is open; close it before renewing the certificate".into());
    }
    let certificate = engine
        .renew_certificate(&device, &connection)
        .map_err(explained)?;
    person.tell(&format!(
        "Renewed. The new certificate is valid until {}.",
        certificate.valid_till()
    ));
    // ZIMRA refuses the old certificate from here on.
    let registration = engine
        .registration(device.id())?
        .ok_or(EngineError::NotRegistered(device.id()))?;
    let connection = Connection::to_server(
        &server(registration.environment),
        &registration,
        &certificate,
        device.signer(),
    )?;
    show(&device, &connection, &certificate, person)
}

/// Opens a device that is registered.
fn open(
    options: &Options<'_>,
    person: &mut dyn Person,
    server: &dyn Fn(Environment) -> Server,
) -> Result<(Engine, Device, DeviceCertificate, Connection)> {
    const MISSING: &str = "the device is not registered in this folder; see `tela help`";
    let (id, folder) = (options.device()?, options.folder());
    let database = folder.join("tela.db");
    if !database.exists() {
        return Err(MISSING.into());
    }
    let engine = Engine::open(database)?;
    let registration = engine.registration(id)?.ok_or(MISSING)?;
    let certificate = engine.certificate(id)?.ok_or(MISSING)?;
    let signer = open_key(&key_file(&folder, id), person)?;
    let connection = Connection::to_server(
        &server(registration.environment),
        &registration,
        &certificate,
        Arc::clone(&signer),
    )?;
    let device = engine.device(id, signer).map_err(|error| match error {
        EngineError::UnknownDevice(_) => {
            "registering didn't finish; run `tela register` again".into()
        }
        other => Box::<dyn Error>::from(other),
    })?;
    Ok((engine, device, certificate, connection))
}

/// Fetches the config and the status, which also proves that the certificate
/// works.
fn show(
    device: &Device,
    connection: &Connection,
    certificate: &DeviceCertificate,
    person: &mut dyn Person,
) -> Result {
    let config = device.refresh_config(connection).map_err(explained)?;
    let status = device.fdms_status(connection).map_err(explained)?;
    let day = match status.day {
        FdmsDay::Closed => "closed",
        FdmsDay::Opened => "open",
        FdmsDay::CloseInitiated => "being closed",
        FdmsDay::CloseFailed => "open, because closing it failed",
    };
    person.tell(&format!(
        "Connected to ZIMRA's TEST system as device {}.
  Taxpayer:       TIN {}, {}
  Last day:       {} ({day})
  Last receipt:   {}
  Tax rates:      {}
  Certificate:    valid until {}, renew from {}
  Clock:          {}",
        device.id(),
        config.fiscal.seller_tin,
        if config.fiscal.vat_payer {
            "registered for VAT"
        } else {
            "not registered for VAT"
        },
        number(status.last_day_no.map(|no| no.get())),
        number(status.last_global_no.map(|no| no.get())),
        config.fiscal.taxes.len(),
        certificate.valid_till(),
        certificate.renew_from(),
        clock(connection.clock_difference()),
    ));
    Ok(())
}

/// Receipts dated far from ZIMRA's own time are marked as faulty.
fn clock(difference: Option<i64>) -> String {
    match difference {
        None => "ZIMRA didn't say what time it has".to_owned(),
        Some(seconds) if seconds.unsigned_abs() <= 30 => "agrees with ZIMRA's".to_owned(),
        Some(seconds) => format!(
            "WRONG: this machine is {} seconds {} ZIMRA. Set it before issuing receipts",
            seconds.unsigned_abs(),
            if seconds > 0 { "behind" } else { "ahead of" }
        ),
    }
}

fn open_key(path: &Path, person: &mut dyn Person) -> Result<Arc<dyn Signer>> {
    let passphrase = person.ask_secret("Passphrase of the device's key")?;
    Ok(Arc::new(SoftwareKey::open(path, &passphrase)?))
}

/// Makes a folder that only its owner can open.
fn make_private(folder: &Path) -> Result {
    if folder.is_dir() {
        return Ok(());
    }
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    Ok(builder.create(folder)?)
}

/// Adds what FDMS's short answers usually mean.
pub(crate) fn explained(error: EngineError) -> Box<dyn Error> {
    let EngineError::FdmsRefused { status, code, .. } = &error else {
        return error.into();
    };
    let meaning = match (status, code.as_str()) {
        (_, "DEV01") => "the device number or serial number is wrong, or the device isn't active",
        (_, "DEV02") => {
            "the activation key is wrong or was used before. A key works once: to use it again, \
             choose Reset Device Activation for the device in ZIMRA's portal"
        }
        (_, "DEV03") => "ZIMRA didn't accept the certificate request; check the serial number",
        (_, "DEV04") => "this device model is blacklisted",
        (_, "DEV05") => "the taxpayer isn't active",
        (_, "DEV06") => "the model name and version aren't the ones registered with ZIMRA",
        (401, _) => {
            "ZIMRA didn't accept the certificate. It only takes the latest one, so the device may \
             have been registered or renewed somewhere else since"
        }
        _ => return error.into(),
    };
    format!("{error}: {meaning}").into()
}
