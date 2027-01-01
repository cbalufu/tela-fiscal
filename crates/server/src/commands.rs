//! What each command does.

use std::error::Error;
use std::net::{Ipv4Addr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tela_fiscal_engine::core::{Currency, DeviceId, KeyProtection, ReceiptGlobalNo, Signer};
use tela_fiscal_engine::{
    ActivationKey, Clock, Connection, Device, DeviceCertificate, DeviceModel, Engine, EngineError,
    Environment, FdmsDay, IdempotencyKey, OpenError, Registrar, Registration, Server, SoftwareKey,
    SystemClock,
};

use crate::api::{self, KeyFiles};
use crate::files::{self, make_private};
use crate::keys::{self, KeyStore, key_file};
use crate::terminal::Person;
use crate::test_day::{self, close, send_all};
use tela_fiscal_service::setup::{self, Ready};
use tela_fiscal_service::{Service, Settings};

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

const HELP: &str = "\
Tela, for ZIMRA's TEST system only. Not affiliated with or endorsed by ZIMRA.

  tela register --device <number> --serial <serial number>
                --model-name <name> --model-version <version>
      Registers a device. Asks for the activation key without showing it. If
      other software used the device before, add --last-receipt <number> with
      the last global number it issued: ZIMRA can report too low a number.
      On Windows, add --key-store tpm to keep the signing key in the computer's
      security chip (TPM) instead of a file with a passphrase.
  tela status --device <number>
      Asks ZIMRA where the device stands.
  tela test-day --device <number>
      Opens a day, issues two invoices and a credit note, and closes the day.
      Add --second-currency <code> to do the same in another currency too.
  tela renew --device <number>
      Renews the device certificate.

  tela serve
      Runs the local HTTP API for every device in the folder, and sends their
      receipts. Programs on this machine can use it with the token that Tela
      saves in the api-token file. Add --port <number> for a port other than
      8437, and --passphrase-file <file> to start without anyone typing. Keys
      in the TPM need no passphrase. Add --key-store tpm to put the keys of new
      devices there.

  tela open-day --device <number>
  tela submit --device <number> --file <receipt.json>
      Issues a receipt and sends it. Doing it again with the same file returns
      the same receipt.
  tela close-day --device <number>
  tela support-export --device <number> --output <file>
      Writes a file to send to whoever helps you. It has no names, amounts,
      taxpayer numbers, invoice numbers, keys or tokens.

  Only one Tela can use a folder at a time, so stop `tela serve` before using
  another command, or use the API.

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
                &[
                    "device",
                    "serial",
                    "model-name",
                    "model-version",
                    "last-receipt",
                    "key-store",
                    "folder",
                ],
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
        "serve" => serve(
            &Options::read(options, &["port", "passphrase-file", "key-store", "folder"])?,
            person,
            server,
        ),
        "open-day" => open_day(
            &Options::read(options, &["device", "folder"])?,
            person,
            server,
        ),
        "submit" => submit(
            &Options::read(options, &["device", "file", "folder"])?,
            person,
            server,
        ),
        "close-day" => close_day(
            &Options::read(options, &["device", "folder"])?,
            person,
            server,
        ),
        "support-export" => support_export(
            &Options::read(options, &["device", "output", "folder"])?,
            person,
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
            let known = known.contains(&name);
            if !known && (name.contains("key") || name.contains("pass")) {
                return Err(
                    "never put a key or passphrase in a command: other programs can see it, and \
                     it stays in the history. Leave it out, and Tela asks for it. If the key was \
                     real, clear it from your terminal's history"
                        .into(),
                );
            }
            // Not repeated, for the same reason.
            if !known || argument.contains('=') {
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

    fn key_store(&self) -> Result<Option<KeyStore>> {
        self.get("key-store").map(KeyStore::parse).transpose()
    }

    fn folder(&self) -> PathBuf {
        self.get("folder").unwrap_or("tela-data").into()
    }
}

/// Opens the database in a folder.
fn open_engine(folder: &Path) -> Result<Engine> {
    Engine::open(folder.join("tela.db")).map_err(|error| match error {
        OpenError::InUse => "another Tela is using this folder. If it is `tela serve`, stop it \
                             first, or use its API"
            .into(),
        error => error.into(),
    })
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
    let last_used = match options.get("last-receipt") {
        Some(no) => Some(
            no.parse()
                .ok()
                .and_then(|no| ReceiptGlobalNo::new(no).ok())
                .ok_or("--last-receipt needs the global number of a receipt")?,
        ),
        None => None,
    };
    let key_store = options.key_store()?;
    let device = registration.device;
    let folder = options.folder();
    make_private(&folder)?;
    let engine = open_engine(&folder)?;
    let key_file = key_file(&folder, device);
    let kept = KeyStore::of(&key_file)?;
    if let (Some(wanted), Some(kept)) = (key_store, kept)
        && wanted != kept
    {
        return Err(format!(
            "this device already has a signing key {}, and a key can't be moved. To make a new \
             one, send every receipt and close the day, choose Reset Device Activation in ZIMRA's \
             portal, move {} out of Tela's folder, and register again",
            match kept {
                KeyStore::File => "in a file",
                KeyStore::Tpm => "in this computer's security chip",
            },
            key_file.file_name().unwrap_or_default().display(),
        )
        .into());
    }
    let place = server(registration.environment);
    let mut opened = None;
    if engine.certificate(device)?.is_some() {
        let why = if kept.is_some() {
            // Registered before, but something may have stopped it from finishing.
            let (saved, certificate) = setup::registered(&engine, device)?;
            let saved = setup::with_model(saved, &registration);
            let signer = open_key(&key_file, person)?;
            let connection =
                Connection::to_server(&place, &saved, &certificate, Arc::clone(&signer))?;
            if setup::still_accepted(&connection, device)? {
                finish(
                    &engine,
                    &saved,
                    certificate,
                    signer,
                    last_used,
                    person,
                    &place,
                )?;
                return Ok(engine.save_registration(&saved)?);
            }
            opened = Some(signer);
            "ZIMRA no longer accepts this device's certificate"
        } else {
            "This device's signing key is not in the folder any more"
        };
        person.tell(&format!(
            "{why}, so it has to be registered again. First choose Reset Device Activation for it \
             in ZIMRA's portal."
        ));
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
    } else if kept.is_some() {
        // From an attempt that failed. FDMS may have tied the device to it.
        open_key(&key_file, person)?
    } else if key_store == Some(KeyStore::Tpm) {
        let key = keys::create_in_tpm(&key_file, device).map_err(|error| {
            format!("{error}. Nothing was registered, and the activation key was not used")
        })?;
        person.tell(
            "Made the signing key in this computer's security chip. Only this Windows user can \
             use it, and it can't be copied. Without it, for example after clearing the chip or \
             installing Windows again, the device has to be registered again.",
        );
        key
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
    finish(
        &engine,
        &registration,
        certificate,
        signer,
        last_used,
        person,
        &place,
    )
}

/// Makes the first call with the new certificate, and gets the device ready.
fn finish(
    engine: &Engine,
    registration: &Registration,
    certificate: DeviceCertificate,
    signer: Arc<dyn Signer>,
    last_used: Option<ReceiptGlobalNo>,
    person: &mut dyn Person,
    server: &Server,
) -> Result {
    let (ready, last) = setup::finish(engine, server, registration, certificate, signer, last_used)
        .map_err(explained)?;
    if let Some(last) = last.filter(|last| last.global_no.is_some() || last.day_no.is_some()) {
        person.tell(&format!(
            "This device has been used before. Tela continues after receipt {} and day {}.",
            number(last.global_no.map(|no| no.get())),
            number(last.day_no.map(|no| no.get())),
        ));
    }
    show(&ready.device, &ready.connection, &ready.certificate, person)
}

fn status(
    options: &Options<'_>,
    person: &mut dyn Person,
    server: &dyn Fn(Environment) -> Server,
) -> Result {
    let (_engine, ready) = open(options, person, server)?;
    show(&ready.device, &ready.connection, &ready.certificate, person)
}

fn open_day(
    options: &Options<'_>,
    person: &mut dyn Person,
    server: &dyn Fn(Environment) -> Server,
) -> Result {
    let (_engine, ready) = open(options, person, server)?;
    let day = setup::open_day(&ready.device, &ready.connection).map_err(explained)?;
    person.tell(&format!("Opened day {} at {}.", day.day_no, day.opened_at));
    send_later(&ready, person);
    Ok(())
}

fn submit(
    options: &Options<'_>,
    person: &mut dyn Person,
    server: &dyn Fn(Environment) -> Server,
) -> Result {
    let json = std::fs::read(options.need("file")?)
        .map_err(|error| format!("the receipt file can't be read: {error}"))?;
    let receipt = tela_fiscal_service::new_receipt(files::without_mark(&json))?;
    let (_engine, ready) = open(options, person, server)?;
    ready.device.ask_clock(&ready.connection);
    // An invoice number is never used twice, so it can serve as the key.
    let saved = ready
        .device
        .submit(&key_for(receipt.invoice_no.as_str())?, &receipt)?;
    person.tell(&format!(
        "Signed receipt {} for {} {}, dated {}.\n  {}\n  {}",
        saved.global_no,
        saved.currency,
        saved.total,
        saved.date,
        saved.verification_code,
        saved.qr_url
    ));
    send_later(&ready, person);
    warn(&ready.device, person)
}

/// Says so if the day has to be closed soon.
fn warn(device: &Device, person: &mut dyn Person) -> Result {
    let now = SystemClock.now().ok_or(EngineError::NoClock)?;
    if let Some(day) = device.standing()?.day.filter(|day| day.closes_soon(now)) {
        person.tell(&format!(
            "Close day {} soon. It was opened at {}, and takes no receipts after {} hours.",
            day.day_no, day.opened_at, day.max_hours
        ));
    }
    Ok(())
}

/// An invoice number can have spaces and accents, but a key can't. It can also
/// be too long for one when written like this, and then its UTF-16 is used.
fn key_for(invoice_no: &str) -> Result<IdempotencyKey> {
    let mut key = String::from("invoice-");
    for byte in invoice_no.bytes() {
        if byte.is_ascii_graphic() && byte != b'%' {
            key.push(char::from(byte));
        } else {
            key.push_str(&format!("%{byte:02X}"));
        }
    }
    if let Ok(key) = key.parse() {
        return Ok(key);
    }
    let units = invoice_no.encode_utf16();
    let hex: String = units.map(|unit| format!("{unit:04X}")).collect();
    Ok(format!("invoice16-{hex}").parse()?)
}

/// Sends what is waiting. What can't be sent now is safe, and goes next time.
fn send_later(ready: &Ready, person: &mut dyn Person) {
    if let Err(error) = send_all(&ready.device, &ready.connection, person) {
        person.tell(&format!(
            "Not everything has been sent to ZIMRA yet: {error}. It is saved, and Tela sends it \
             the next time."
        ));
    }
}

fn close_day(
    options: &Options<'_>,
    person: &mut dyn Person,
    server: &dyn Fn(Environment) -> Server,
) -> Result {
    let (_engine, ready) = open(options, person, server)?;
    send_all(&ready.device, &ready.connection, person)?;
    let day = close(&ready.device, &ready.connection, person)?;
    person.tell(&format!("ZIMRA closed day {day}."));
    Ok(())
}

/// Runs the API until something makes it stop.
fn serve(
    options: &Options<'_>,
    person: &mut dyn Person,
    server: &dyn Fn(Environment) -> Server,
) -> Result {
    let port = match options.get("port") {
        Some(port) => port
            .parse::<u16>()
            .ok()
            .filter(|port| *port != 0)
            .ok_or("--port needs a number from 1 to 65535")?,
        None => 8437,
    };
    let key_store = options.key_store()?;
    let folder = options.folder();
    make_private(&folder)?;
    // First, so that a second service stops before it asks for anything.
    let engine = open_engine(&folder)?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .map_err(|error| format!("port {port} can't be used: {error}"))?;
    let kept = KeyStore::all_in(&folder)?;
    let passphrase_file = options.get("passphrase-file");
    let only_tpm = !kept.is_empty() && !kept.contains(&KeyStore::File);
    // Without being told, go on with what the folder has.
    let new_keys = key_store.unwrap_or(if only_tpm && passphrase_file.is_none() {
        KeyStore::Tpm
    } else {
        KeyStore::File
    });
    let passphrase = match passphrase_file {
        Some(path) => Some(files::passphrase(Path::new(path), &folder)?),
        None if new_keys == KeyStore::File || kept.contains(&KeyStore::File) => {
            Some(person.ask_secret("Passphrase of the devices' keys")?)
        }
        None => None,
    };
    let token = files::token(&folder)?;
    let settings = Settings {
        server: server(Environment::Test),
        keys: Box::new(KeyFiles {
            folder: folder.clone(),
            passphrase,
            new_keys,
        }),
        log: Arc::new(|text| eprintln!("tela: {text}")),
    };
    let (service, stopped) = Service::start(engine, settings)?;
    if let Some(why) = service.nothing_works() {
        service.close();
        return Err(why.into());
    }
    person.tell(&format!(
        "Tela is ready at http://127.0.0.1:{port}, for ZIMRA's TEST system only.\nPrograms need \
         the token in {}.",
        files::token_file(&folder).display()
    ));
    std::thread::Builder::new().spawn(move || api::listen(service, &listener, token))?;
    let why = stopped.recv()?;
    Err(format!("{why}. Start Tela again").into())
}

fn support_export(options: &Options<'_>, person: &mut dyn Person) -> Result {
    let (id, folder) = (options.device()?, options.folder());
    let output = Path::new(options.need("output")?);
    let engine = open_existing(&folder)?;
    let signer = open_key(&key_file(&folder, id), person)?;
    let export = crate::support::export(&engine, id, signer)?;
    files::write_private(output, export.as_bytes())
        .map_err(|error| format!("the export can't be saved: {error}"))?;
    person.tell(
        "Saved. It has the numbers, dates and states of days and the latest receipts, and the \
         rules that ZIMRA says they break. Look through it before you send it.",
    );
    Ok(())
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
    let (engine, ready) = open(options, person, server)?;
    let registration = engine.registration(ready.device.id())?;
    if registration.is_none_or(|it| it.environment != Environment::Test) {
        return Err("this only runs on a device of ZIMRA's test system".into());
    }
    test_day::run(&ready.device, &ready.connection, &currencies, person)
}

fn renew(
    options: &Options<'_>,
    person: &mut dyn Person,
    server: &dyn Fn(Environment) -> Server,
) -> Result {
    let (engine, ready) = open(options, person, server)?;
    let Ready {
        device, connection, ..
    } = ready;
    let environment = setup::registered(&engine, device.id())?.0.environment;
    let (certificate, connection) =
        setup::renew(&engine, &server(environment), &device, &connection).map_err(|error| {
            match error {
                EngineError::DayAlreadyOpen => {
                    "a fiscal day is open; close it before renewing the certificate".into()
                }
                other => explained(other),
            }
        })?;
    person.tell(&format!(
        "Renewed. The new certificate is valid until {}.",
        certificate.valid_till()
    ));
    show(&device, &connection, &certificate, person)
}

const MISSING: &str = "the device is not registered in this folder; see `tela help`";

/// Opens a database that must be there already.
fn open_existing(folder: &Path) -> Result<Engine> {
    if folder.join("tela.db").exists() {
        open_engine(folder)
    } else {
        Err(MISSING.into())
    }
}

/// Opens a device that is registered.
fn open(
    options: &Options<'_>,
    person: &mut dyn Person,
    server: &dyn Fn(Environment) -> Server,
) -> Result<(Engine, Ready)> {
    let (id, folder) = (options.device()?, options.folder());
    let engine = open_existing(&folder)?;
    let explain = |error| match error {
        EngineError::NotRegistered(_) => MISSING.into(),
        EngineError::UnknownDevice(_) => {
            "registering didn't finish; run `tela register` again".into()
        }
        other => Box::<dyn Error>::from(other),
    };
    // Before asking for the passphrase, which would be for nothing.
    let (registration, _) = setup::registered(&engine, id).map_err(explain)?;
    let signer = open_key(&key_file(&folder, id), person)?;
    let ready =
        setup::open(&engine, &server(registration.environment), id, signer).map_err(explain)?;
    Ok((engine, ready))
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
  Signing key:    {}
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
        match device.signer().protection() {
            KeyProtection::Hardware => "in this computer's security chip",
            KeyProtection::Software => "protected by software",
        },
        clock(connection.clock_difference()),
    ));
    warn(device, person)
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
    keys::open(path, || person.ask_secret("Passphrase of the device's key"))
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
